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
xclient=
shutdown_packaged_child() {
  local code=$?
  if [[ -n "$xclient" ]]; then
    kill -TERM "$xclient" 2>/dev/null || true
    wait "$xclient" || true
  fi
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
env -i PATH=/usr/bin:/bin TERM="${TERM:-linux}"   HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME"   XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" XDG_SESSION_ID="$XDG_SESSION_ID"   LIBSEAT_BACKEND=logind "$holder" --packaged-session-xwayland-preview >> "$work/render.log" 2>&1 &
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
deadline=$((SECONDS+12))
until grep -Fxq 'MELANIA_PACKAGED_X11_READY=true' "$work/render.log"; do
  (( SECONDS < deadline )) || fail packaged_x11_ready_timeout
  kill -0 "$child" || fail packaged_x11_compositor_exited
  sleep .1
done
# This independent test stays in the already-authenticated disposable user.
# No authority contents, cookie, or private runtime path are logged.
shopt -s nullglob
authorities=("$XDG_RUNTIME_DIR"/melania-xauth-*/Xauthority)
shopt -u nullglob
[[ "${#authorities[@]}" == 1 ]] || fail missing_unique_packaged_x11_authority
authority="${authorities[0]}"
[[ ! -L "$authority" && "$(stat -c '%u:%a:%F' "$authority")" == "$EUID:600:regular file" ]] ||
  fail unsafe_packaged_x11_authority
test_x11() {
  timeout -k 1s 4s env -i PATH=/usr/bin:/bin LC_ALL=C DISPLAY=:317 XAUTHORITY="$1" \
    /usr/bin/xdpyinfo >/dev/null 2>&1
}
test_x11 "$authority" || fail packaged_authorized_x11_client_refused
if test_x11 /dev/null; then fail packaged_unauthenticated_x11_client_accepted; fi
test_x11 "$authority" || fail packaged_x11_unavailable_after_negative_case
printf '%s\n' 'MELANIA_PACKAGED_X11_LOCAL_AUTH_PASS=true' >> "$work/render.log"
[[ -f "$payload/packaged-preview-s3" && "$continuity" == YES_DISPOSABLE_QEMU ]] ||
  fail missing_protected_x11_witness_scope
witness="$shell_root/melania-x11-paint-probe"
[[ "$(stat -c '%u:%a:%F' "$witness")" == '0:755:regular file' ]] ||
  fail untrusted_x11_paint_witness
fifo="$work/x11-witness-command"
mkfifo -m 0600 "$fifo"
exec {x11_control}<>"$fifo"
rm -- "$fifo"
timeout -k 2s 165s env -i PATH=/usr/bin:/bin LC_ALL=C HOME="$HOME" \
  DISPLAY=:317 XAUTHORITY="$authority" "$witness" <&"$x11_control" {x11_control}>&- \
  >> "$work/render.log" 2>&1 &
xclient=$!
deadline=$((SECONDS+18))
until grep -Eq '^MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$' "$work/render.log"; do
  (( SECONDS < deadline )) || fail missing_x11_window_scanout
  kill -0 "$xclient" "$child" || fail x11_window_witness_exited
  sleep .1
done
read_x11_id() {
  timeout -k 1s 4s env -i PATH=/usr/bin:/bin LC_ALL=C DISPLAY=:317 XAUTHORITY="$authority" \
    /usr/bin/xwininfo -name 'Melania X11 repaint witness' |
    awk '/Window id:/ {id=$4; ids++} /Map State: IsViewable/ {maps++}
         END {if(ids!=1 || maps!=1 || id !~ /^0x[0-9a-f]+$/) exit 1; print id}'
}
if [[ -f "$payload/packaged-preview-s3" ]]; then
  x11_before="$(read_x11_id)" || fail packaged_original_x11_xid_missing
fi
if [[ "$expected_outputs" == 2 ]]; then
  # The hash-checked disposable payload is a separate ordinary XDG client.
  # Only the client gets the test opt-in; the compositor stays unchanged.
  [[ -f "$payload/client" && "$(stat -c %a "$payload/client")" == 555 ]] ||
    fail packaged_native_client_wrong_payload
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_START=true' >> "$work/render.log"
  client_fixture=()
  client_budget=40s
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
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_CALLBACKS=12' >> "$work/render.log"
fi
kill -0 "$xclient" || fail mapped_x11_window_not_live_after_wayland
if [[ -f "$payload/packaged-preview-s3" ]]; then
  x11_after="$(read_x11_id)" || fail packaged_original_x11_xid_missing_after_s3
  [[ "$x11_before" == "$x11_after" ]] || fail packaged_x11_window_replaced_after_s3
  awk '
    /^MELANIA_NATIVE_INSTALLED_SLEEP_RETAINED_SHM_ROLES=4$/ {kept=NR}
    /^MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true$/ {retired=NR}
    /^MELANIA_NATIVE_INSTALLED_SLEEP_EVIDENCE kernel=true clock=true$/ {slept=NR}
    /^MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_SHM_ROLES=4$/ {count=NR}
    /^MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_ORIGINAL_ROLE_SET_VERIFIED=true$/ {same=NR}
    /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {resumed=NR}
    END {exit !(kept && kept<retired && retired<slept && slept<count && count<same && same<resumed)}
  ' "$work/render.log" || fail packaged_x11_missing_protected_role_continuity
  printf '%s\n' 'MELANIA_PACKAGED_X11_ORIGINAL_VIEWABLE_XID_AFTER_S3=true' >> "$work/render.log"
  printf '%s\n' 'MELANIA_PACKAGED_X11_POST_S3_REPAINT_REQUEST=true' >> "$work/render.log"
  printf R >&"$x11_control"
  deadline=$((SECONDS+38))
  until awk '
    /^MELANIA_PACKAGED_X11_POST_S3_REPAINT_REQUEST=true$/ {request=NR}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_CLIENT_PASS=true$/ {green_client=NR}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_X11_CLICK_RECEIVED=true$/ {click=NR}
    /^MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
      if(request) {split($1,v,"="); seen[v[2],$2,$3]=1}
    }
    /^MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
      split($1,v,"=");
      if(request && seen[v[2],$2,$3] && seen[v[2],$2,$3]++==1) {
        if(!click) {green=NR; epoch=v[2]; last=$2+0}
        else if(green && v[2]==epoch && $2+0>last) amber=NR
      }
    }
    END {exit !(request && green_client>request && green>request && click>green_client &&
                 click>green && amber>click)}
  ' "$work/render.log"; do
    (( SECONDS < deadline )) || fail packaged_original_x11_missing_fresh_post_s3_scanout
    kill -0 "$xclient" "$child" || fail packaged_x11_paint_witness_exited
    sleep .1
  done
  printf '%s\n' 'MELANIA_PACKAGED_X11_POST_S3_CLICK_AND_FRESH_KMS_PASS=true' >> "$work/render.log"
  sleep 4
fi
printf Q >&"$x11_control"
exec {x11_control}>&-
wait "$xclient" || fail packaged_x11_paint_witness_did_not_exit
xclient=
kill -TERM "$child"
wait "$child" || fail packaged_preview_did_not_restore_console
child=
deadline=$((SECONDS+4))
while [[ -e "$authority" || -S /tmp/.X11-unix/X317 ]]; do
  if (( SECONDS >= deadline )); then
    [[ ! -e "$authority" ]] || fail packaged_x11_authority_not_retired
    fail packaged_x11_socket_not_retired
  fi
  sleep .1
done
printf '%s\n' 'MELANIA_PACKAGED_X11_RESOURCES_RETIRED=true' >> "$work/render.log"
record_drm_inventory after >> "$work/render.log"
[[ ! -e "$XDG_RUNTIME_DIR/$socket" && ! -e "/proc/$panel" && ! -e "/proc/$desktop" ]] ||
  fail packaged_preview_resources_not_retired
awk -v heads="$expected_outputs" '
  /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=[1-9][0-9]* verified=[1-9][0-9]*$/ {
    split($2,a,"="); split($3,b,"="); if(a[2]==heads && b[2]==heads) boot=NR; boots++
  }
  /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=[1-9][0-9]* size=[1-9][0-9]*x[1-9][0-9]* refresh_millihz=[1-9][0-9]*$/ {
    if (routes[$2]++) duplicates++; modes++
  }
  /^MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true / {panel=NR; panels++}
  /^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true / {desktop=NR; desktops++}
  /^MELANIA_PACKAGED_X11_READY=true$/ {x11=NR; x11ready++}
  /^MELANIA_PACKAGED_X11_LOCAL_AUTH_PASS=true$/ {xauth=NR; x11auth++}
  /^MELANIA_QEMU_DM_PACKAGED_APP_START=true$/ {app=NR; starts++}
  /^MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    split($1, v, "=")
    if (xauth && !app) x11scanouts[v[2],$2,$3]=1
    if (app && !appdone) scanouts[v[2],$2,$3]=1
  }
  /^MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    split($1,v,"=")
    if (!app && x11scanouts[v[2],$2,$3] && !x11paint) x11paint=NR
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
              boot && boot<panel && panel<desktop && desktop<x11 && x11<xauth &&
              xauth<restore && restore<released && x11ready==1 && x11auth==1 &&
              (heads==1 || (starts==1 && finishes==1 && xauth<x11paint && x11paint<app && app<appdone &&
               appdone<restore && appframes==12 && !invalid)))}
' "$work/render.log" || fail packaged_preview_missing_ordered_KMS_and_restore
printf 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_OUTPUTS=%s\n' "$expected_outputs"
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_SESSION_PASS=true'
# Existing Greetd fixture requires this to start a fresh Labwc login.
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
