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
panel_child=
cleanup_lock() {
  if [[ -n "$panel_child" ]]; then kill -TERM "$panel_child" 2>/dev/null || true; wait "$panel_child" || true; fi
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
startup=no
if [[ -f "$payload/panel-opt-in" ]]; then
  case "$(cat "$payload/panel-opt-in")" in
    INSTALLED_LOCK_DISPOSABLE_QEMU)
      export MELANIA_NATIVE_QEMU_RETAINED_PANEL=INSTALLED_LOCK_DISPOSABLE_QEMU ;;
    INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU)
      startup=yes
      export MELANIA_NATIVE_QEMU_RETAINED_PANEL=INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU
      unset MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD
      unset MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL MELANIA_QEMU_INSTALLED_LOCK_SHORTCUT
      ;;
    INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU)
      startup=lock
      export MELANIA_NATIVE_QEMU_RETAINED_PANEL=INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU
      unset MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE
      ;;
    *) fail invalid_installed_panel_mode ;;
  esac
fi
if [[ -e "$payload/desktop-opt-in" ]]; then
  desktop_mode="$(cat "$payload/desktop-opt-in")"
  [[ ( "$startup" == yes && "$desktop_mode" == YES_DISPOSABLE_QEMU ) ||
     ( "$startup" == lock && "$desktop_mode" == AUTH_DISPOSABLE_QEMU ) ]] ||
    fail invalid_installed_desktop_mode
  export MELANIA_NATIVE_QEMU_DESKTOP_BOOTSTRAP="$desktop_mode"
fi
pointer_mode=no
if [[ -e "$payload/desktop-pointer-opt-in" ]]; then
  pointer_mode="$(cat "$payload/desktop-pointer-opt-in")"
  if [[ "$pointer_mode" == START_LOCK_DISPOSABLE_QEMU ]]; then
    [[ "$startup" == lock && "$desktop_mode" == AUTH_DISPOSABLE_QEMU ]] ||
      fail invalid_installed_start_lock
  else
    [[ "$startup" == yes && "$desktop_mode" == YES_DISPOSABLE_QEMU ]] ||
      fail invalid_installed_desktop_pointer
  fi
  case "$pointer_mode" in
    START_LOCK_DISPOSABLE_QEMU) export MELANIA_NATIVE_QEMU_START=AUTH_DISPOSABLE_QEMU ;;
    YES_DISPOSABLE_QEMU) export MELANIA_NATIVE_QEMU_DESKTOP_POINTER=YES_DISPOSABLE_QEMU ;;
    START_DISPOSABLE_QEMU) export MELANIA_NATIVE_QEMU_START=YES_DISPOSABLE_QEMU ;;
    START_SEARCH_DISPOSABLE_QEMU|START_SETTINGS_DISPOSABLE_QEMU)
      export MELANIA_NATIVE_QEMU_START=YES_DISPOSABLE_QEMU
      export MELANIA_NATIVE_QEMU_START_SEARCH=YES_DISPOSABLE_QEMU
      if [[ "$pointer_mode" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
        export MELANIA_NATIVE_QEMU_START_SETTINGS=YES_DISPOSABLE_QEMU
      fi
      ;;
    *) fail invalid_installed_desktop_pointer ;;
  esac
fi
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
if [[ "$startup" != no ]]; then
  # The compositor, not this shell, launches and owns the GTK panel.
  # No test wl_surface or xdg_toplevel process is started in this mode.
  await_root shell-startup-complete
  shell_pid="$(sed -n 's/^MELANIA_NATIVE_SHELL_BOOTSTRAP_CHILD_PID=//p' "$work/render.log")"
  [[ "$shell_pid" =~ ^[1-9][0-9]*$ &&
     "$(readlink "/proc/$shell_pid/exe")" == "$payload/melania-panel" ]] ||
    fail installed_shell_child_not_alive_at_logout
  desktop_pid=
  if [[ -e "$payload/desktop-opt-in" ]]; then
    desktop_pid="$(sed -n 's/^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID=//p' "$work/render.log")"
    [[ "$desktop_pid" =~ ^[1-9][0-9]*$ && "$desktop_pid" != "$shell_pid" &&
       "$(readlink "/proc/$desktop_pid/exe")" == "$payload/melania-desktop-surface" ]] ||
      fail installed_desktop_child_not_alive_at_logout
    if [[ "$pointer_mode" == YES_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_DESKTOP_CONTEXT_OPEN=true' "$work/desktop.log")" == 1 ]] ||
        fail installed_desktop_did_not_open_one_context_menu
      grep -Fqx 'MELANIA_QEMU_PANEL_CLOCK_SNAPSHOT_PINNED=true' "$work/panel.log" ||
        fail installed_desktop_pointer_clock_not_pinned
      awk '
        /^MELANIA_NATIVE_DESKTOP_RIGHT_BUTTON=true x=[0-9]+ y=[0-9]+$/ {
          split($2,x,"="); split($3,y,"=");
          if(x[2]>=457 && x[2]<=463 && y[2]>=172 && y[2]<=178) p=NR; pc++
        }
        /^MELANIA_NATIVE_DESKTOP_RIGHT_BUTTON=false x=[0-9]+ y=[0-9]+$/ {
          split($2,x,"="); split($3,y,"=");
          if(x[2]>=457 && x[2]<=463 && y[2]>=172 && y[2]<=178) u=NR; uc++
        }
        /^MELANIA_NATIVE_RETAINED_DESKTOP_KMS_ACK=[0-9]+ connector=[1-9][0-9]* slot=2$/ {
          if(p) k=NR
        }
        END {exit !(pc==1 && uc==1 && p && p<u && p<k)}
      ' "$work/render.log" || fail installed_desktop_context_without_exact_input_and_render
      printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_DESKTOP_CONTEXT_SESSION_PASS=true'
    elif [[ "$pointer_mode" == START_DISPOSABLE_QEMU ]]; then
      grep -Fqx 'MELANIA_QEMU_PANEL_CLOCK_SNAPSHOT_PINNED=true' "$work/panel.log" ||
        fail installed_start_pointer_clock_not_pinned
      awk '
        /^MELANIA_NATIVE_START_PANEL_LEFT_BUTTON=(true|false) x=[0-9]+ y=[0-9]+$/ {
          split($1,b,"="); split($2,x,"="); split($3,y,"=");
          if(x[2]<27 || x[2]>33 || y[2]<752 || y[2]>758) bad=1
          if(b[2]=="true") {if(p!=u) bad=1; p++}
          else {if(p!=u+1) bad=1; u++}
        }
        /^MELANIA_NATIVE_RETAINED_START_KMS_ACK=[0-9]+ connector=[1-9][0-9]* slot=3$/ {
          if (p==u && p%2==1 && shown==hidden) shown++
          else if (p<1 || shown<1) bad=1
        }
        /^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=[0-9]+ connector=[1-9][0-9]* slot=3$/ {
          if(p<2 || p%2!=0 || p!=u || shown!=hidden+1) bad=1
          hidden++
        }
        END {exit !(p==4 && u==4 && shown>=2 && hidden==2 && !bad)}
      ' "$work/render.log" || fail installed_start_without_exact_input_and_render_cycle
      printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_POINTER_SESSION_PASS=true'
    elif [[ "$pointer_mode" == START_SEARCH_DISPOSABLE_QEMU ]]; then
      grep -Fqx 'MELANIA_QEMU_PANEL_CLOCK_SNAPSHOT_PINNED=true' "$work/panel.log" ||
        fail installed_start_search_clock_not_pinned
      [[ "$(grep -Fxc 'MELANIA_QEMU_GTK_START_SEARCH_FILE_EXACT=true' "$work/panel.log")" == 1 ]] ||
        fail missing_exact_gtk_start_search
      awk '
        BEGIN { split("33 23 38 18 1", key, " ") }
        /^MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS=true$/ { f++; if(f==1) on=NR }
        /^MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS=false$/ { d++; if(d==1) off=NR }
        /^MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE code=[0-9]+ pressed=(true|false) visible=(true|false)$/ {
          split($2,c,"="); split($3,p,"="); split($4,v,"=");
          n++;
          if(c[2]!=key[int((n+1)/2)] || p[2]!=(n%2?"true":"false")) bad=1
          if(n<=9 && (v[2]!="true" || f!=1 || d!=0)) bad=1
          if(n==1) first=NR
          if(n==9) escape=NR
        }
        /^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=[0-9]+ connector=[1-9][0-9]* slot=3$/ {
          r++; if(r==1) hidden=NR
        }
        END {exit !(f==2 && d==2 && n==10 && r==2 && on<first && first<escape && escape<off && off<hidden && !bad)}
      ' "$work/render.log" || fail start_search_keyboard_or_retirement_not_verified
      printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SEARCH_SESSION_PASS=true'

    fi
  fi
  kill -TERM "$child"
  wait "$child" || fail installed_shell_compositor_cleanup_failed
  child=
  ! kill -0 "$shell_pid" 2>/dev/null || fail installed_shell_left_child_after_logout
  if [[ -n "$desktop_pid" ]]; then
    ! kill -0 "$desktop_pid" 2>/dev/null || fail installed_desktop_left_child_after_logout
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_DESKTOP_CHILD_RETIRED=true'
  fi
  [[ ! -S "$XDG_RUNTIME_DIR/$socket" && ! -e "$work/client.log" ]] ||
    fail installed_shell_left_socket_or_test_client
  awk '
    /^MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true$/ && !q {q=NR}
    /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ && !r {r=NR}
    /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ && !d {d=NR}
    /^MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true$/ && !s {s=NR}
    END {exit !(q && q < r && r < d && d < s)}
  ' "$work/render.log" || fail installed_shell_console_restore_unverified
  if [[ "$startup" == lock ]]; then
    grep -Fqx 'MELANIA_QEMU_PANEL_CLOCK_SNAPSHOT_PINNED=true' "$work/panel.log" ||
      fail missing_native_empty_shell_clock_snapshot
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_CLOCK_PINNED=true'
    for marker in LOCAL_SHORTCUT INPUT_ISOLATED REQUEST_RECHECKED CURRENT_FRONTS_RECHECKED STATE_PUBLISHED PAM_DENIED INPUT_RESTORED; do
      grep -Fqx "MELANIA_NATIVE_QEMU_LIVE_LOCK_${marker}=true" "$work/render.log" ||
        fail "missing_native_empty_shell_protection: $marker"
    done
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_SESSION_PASS=true'
  else
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_SESSION_PASS=true'
  fi
  printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
  return
fi
WAYLAND_DISPLAY="$socket" MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
  MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_LIVE_LOCK_HOLD_CLIENT=YES_DISPOSABLE_QEMU MELANIA_QEMU_LIVE_LOCK_INPUT_CLIENT=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_LIVE_LOCK_SHORTCUT_CLIENT=YES_DISPOSABLE_QEMU \
  "$payload/lock-client" > "$work/client.log" 2>&1 &
client_pid=$!
if [[ -f "$payload/panel-opt-in" ]]; then
  await_root start-retained-panel
  # Observe the real authenticated systemd user bus, not a private bus
  # created just for the test. The probe must ignore inherited addresses.
  bus_bound="$(XDG_SESSION_ID=not-the-real-login DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
    /usr/bin/melania-native-diagnostic --inspect-native-shell-bus)" ||
    fail installed_native_shell_user_bus_not_bound
  [[ "$bus_bound" == MELANIA_NATIVE_USER_BUS_BOUND=true ]] ||
    fail wrong_installed_native_shell_user_bus_observation
  printf '%s\n' "$bus_bound"
  bus_address="unix:path=/run/user/$EUID/bus"
  mkdir -m 0700 "$work/panel-config"
  LD_LIBRARY_PATH="$payload" MELANIA_BUNDLE_DATA_DIR="$payload" GTK_A11Y=none \
  GSK_RENDERER=cairo GDK_BACKEND=wayland GSETTINGS_BACKEND=memory WAYLAND_DISPLAY="$socket" \
  XDG_CONFIG_HOME="$work/panel-config" DBUS_SESSION_BUS_ADDRESS="$bus_address" \
    "$payload/melania-panel" > "$work/panel.log" 2>&1 &
  panel_child=$!
  end=$((SECONDS+35))
  owned=
  while ((SECONDS < end)); do
    kill -0 "$panel_child" || fail installed_panel_exited_before_bus_registration
    owned="$(busctl --address="$bus_address" --timeout=2 call org.freedesktop.DBus /org/freedesktop/DBus \
      org.freedesktop.DBus GetConnectionUnixProcessID s org.melaniadesktop.Panel 2>/dev/null || true)"
    [[ "$owned" == "u $panel_child" ]] && break
    sleep .1
  done
  [[ "$owned" == "u $panel_child" &&
     "$(readlink "/proc/$panel_child/exe")" == "$payload/melania-panel" ]] ||
    fail installed_panel_user_bus_owner_unverified
  printf 'MELANIA_QEMU_DM_RETAINED_PANEL_USER_BUS_PID_BOUND=true\n'
fi
await_root lock-complete
if [[ -n "$panel_child" ]]; then
  kill -0 "$client_pid" "$panel_child" || fail original_installed_panel_or_apps_exited
  kill -TERM "$panel_child"
  wait "$panel_child" || [[ "$?" == 143 ]] || fail installed_panel_shutdown_failed
  panel_child=
  end=$((SECONDS+35))
  until grep -Eq '^MELANIA_NATIVE_RETAINED_PANEL_REMOVED_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=3$' "$work/render.log"; do
    (( SECONDS < end )) || fail missing_installed_panel_removal_receipt
    kill -0 "$child" "$client_pid" || fail installed_native_renderer_or_apps_exited
    sleep .1
  done
  printf '%s\n' 'MELANIA_QEMU_DM_RETAINED_PANEL_CLEANUP_PASS=true'
fi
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
