#!/usr/bin/env bash
# Launch an actual packaged display manager in a disposable QEMU guest only.
# No initial_session, no authenticating through runuser, and no global entry.
set -Eeuo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
die() { printf 'MELANIA_QEMU_DM_GUEST_FAIL=%s\n' "$*"; exit 1; }
[[ "${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-}" == YES_DISPOSABLE_QEMU && $EUID == 0 ]] ||
  die disposable_QEMU_only
vendor="$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)"
model="$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
[[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* || "$vendor $model" == *KVM* ]] ||
  die QEMU_DMI_required
base=/run/melania-native-login
shm=/run/melania-native-qemu
payload=/mnt/melania-native-package
guest=melania-vm-user
greeter=melania-vm-greeter
native_command=/usr/bin/melania-native-diagnostic
[[ -x "$native_command" && -x /usr/sbin/greetd && -x /usr/bin/labwc &&
   -x /usr/bin/wayland-info && -f /etc/pam.d/greetd && -c /dev/tty1 &&
   -d /sys/class/drm/card0 ]] || die missing_native_or_display_manager_dependencies
for dir in "$base" "$shm"; do [[ ! -e "$dir" && ! -L "$dir" ]] || die fixture_path_already_exists; done
! getent passwd "$guest" >/dev/null && ! getent passwd "$greeter" >/dev/null ||
  die fixture_account_already_exists
[[ "$(systemctl is-enabled greetd.service 2>/dev/null || true)" == masked-runtime ]] ||
  die package_greeter_was_not_isolated_from_the_fixture
mkdir -m 0755 "$base"
session_unit=melania-qemu-greetd.service
made_user=0
made_greeter=0
registry=$(mktemp)
cleanup() {
  local code=$?
  set +e
  systemctl stop "$session_unit" >/dev/null 2>&1
  if [[ "$code" != 0 ]]; then
    journalctl --no-pager -u "$session_unit" -n 100 | grep -v -E 'GREETER_SOCK|credential' || true
    loginctl list-sessions --no-legend || true
  fi
  for name in greeter/trace user/native.log user/render.log user/client.log user/panel.log user/labwc.log user/labwc-server.log; do
    if [[ -f "$base/$name" && ! -L "$base/$name" ]]; then cat "$base/$name"; fi
  done
  if [[ "${preview_shell_owned:-0}" == 1 ]]; then
    dpkg --purge melania-packaged-preview-fixture >/dev/null 2>&1 || true
  fi
  if [[ "$made_user" == 1 ]]; then userdel -r "$guest" >/dev/null 2>&1 || true; fi
  if [[ "$made_greeter" == 1 ]]; then userdel "$greeter" >/dev/null 2>&1 || true; fi
  rm -f -- "$registry"
  [[ "$base" != /run/melania-native-login || -L "$base" ]] || rm -rf -- "$base"
  [[ "$shm" != /run/melania-native-qemu || -L "$shm" ]] || rmdir "$shm" 2>/dev/null || true
}
trap cleanup EXIT
touch "$base/DISPOSABLE"
useradd --create-home --shell /bin/sh "$guest"
made_user=1
useradd --system --no-create-home --shell /bin/sh "$greeter"
made_greeter=1
uid="$(id -u "$guest")"
install -d -o "$guest" -g "$(id -gn "$guest")" -m 0700 "$base/user" "$base/user/empty-config" "$shm"
install -d -o "$greeter" -g "$(id -gn "$greeter")" -m 0700 "$base/greeter"
graphical=no
if [[ -f "$payload/login-workload" && "$(cat "$payload/login-workload")" == graphical-lock ]]; then
  graphical=yes
  [[ -f "$payload/login-lock-session.sh" && -x /usr/libexec/melania/pam-verifier &&
     -f /etc/pam.d/melania-native-lock ]] || die graphical_lock_prerequisites_missing
  phase_port=/dev/virtio-ports/org.melania.lock-hold
  second=/sys/class/drm/card0-Virtual-2
  modprobe virtio_console
  for _ in $(seq 1 50); do [[ -c "$phase_port" ]] && break; sleep .1; done
  [[ -c "$phase_port" && -w "$second/status" && "$(cat "$second/enabled")" == disabled ]] ||
    die graphical_lock_device_missing
  printf '%s\n' on > "$second/status"
fi
installed_withdrawal=no
active_geometry=no
selected_survivor=no
selected_survivor_shell_probe=no
shell_probe_requested=no
shell_probe_stopped=no
withdrawal_armed=no
withdrawal_fence_requested=no
withdrawal_disconnected=no
topology_scene_roles=4
reconnect_armed=no
reconnect_fence_requested=no
reconnect_connected=no
if [[ -f "$payload/packaged-preview-mixed-scale" && ! -L "$payload/packaged-preview-mixed-scale" &&
      ( "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-primary ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-scale ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-scale-shell-repaint ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-orientation ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-resolution ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-preview ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-orientation-preview ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-resolution-preview ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-app-race ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-shell-race ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-reconnect ||
        "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-xwayland-reconnect ) ]]; then
  [[ "$(stat -c '%u:%a:%F' "$payload/packaged-preview-mixed-scale")" == '0:444:regular file' &&
     "$(cat "$payload/login-workload")" == packaged-preview &&
     "$(cat "$payload/packaged-preview-outputs")" == 2 &&
     "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-mixed-scale$' "$payload/SHA256SUMS")" == 1 &&
     "$(sha256sum < "$payload/packaged-preview-mixed-scale" | cut -d' ' -f1)" == \
     "$(grep -E '^[a-f0-9]{64}  packaged-preview-mixed-scale$' "$payload/SHA256SUMS" | cut -d' ' -f1)" ]] ||
    die installed_withdrawal_untrusted_payload
  installed_withdrawal=yes
  if [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-primary ]]; then
    installed_withdrawal=primary
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-scale-shell-repaint ]]; then
    installed_withdrawal=preview
    selected_survivor=yes
    selected_survivor_shell_probe=yes
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-scale ]]; then
    installed_withdrawal=preview
    selected_survivor=yes
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-orientation ]]; then
    installed_withdrawal=preview
    selected_survivor=yes
    active_geometry=orientation
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-survivor-resolution ]]; then
    installed_withdrawal=preview
    selected_survivor=yes
    active_geometry=resolution
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-preview ]]; then
    installed_withdrawal=preview
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-orientation-preview ]]; then
    installed_withdrawal=preview
    active_geometry=orientation
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-resolution-preview ]]; then
    installed_withdrawal=preview
    active_geometry=resolution
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-reconnect ]]; then
    installed_withdrawal=reconnect
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-xwayland-reconnect ]]; then
    installed_withdrawal=reconnect
    topology_scene_roles=5
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-app-race ]]; then
    installed_withdrawal=app-race
  elif [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-withdrawal-shell-race ]]; then
    installed_withdrawal=shell-race
  fi
fi
ordinary_lock=no
if [[ -f "$payload/packaged-preview-lock" && ! -L "$payload/packaged-preview-lock" &&
      "$(cat "$payload/packaged-preview-lock")" == ordinary-lock &&
      "$(cat "$payload/login-workload")" == packaged-preview ]]; then
  ordinary_lock=yes
  if [[ -f "$payload/packaged-preview-s3" ]]; then
    [[ ! -L "$payload/packaged-preview-s3" &&
       "$(cat "$payload/packaged-preview-s3")" == deep &&
       "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-s3$' "$payload/SHA256SUMS")" == 1 ]] ||
      die ordinary_s3_untrusted_payload
    phase_port=/dev/ttyS1
    [[ -c "$phase_port" && ! -L "$phase_port" &&
       "$(stat -c '%u:%t:%T' "$phase_port")" == 0:4:41 ]] ||
      die ordinary_s3_phase_uart_missing
    ! systemctl is-active --quiet serial-getty@ttyS1.service ||
      die ordinary_s3_phase_uart_in_use
    chmod 0600 "$phase_port" || die ordinary_s3_phase_uart_permissions
    stty -F "$phase_port" raw -echo clocal -hupcl min 1 time 0 115200 ||
      die ordinary_s3_phase_uart_setup
    printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_PHASE_UART=true
  else
    phase_port=/dev/virtio-ports/org.melania.lock-hold
    modprobe virtio_console
    for _ in $(seq 1 50); do [[ -c "$phase_port" ]] && break; sleep .1; done
    [[ -c "$phase_port" ]] || die ordinary_lock_phase_device_missing
  fi
fi
bytes=24
[[ "$graphical" != yes && "$ordinary_lock" != yes ]] || bytes=12
secret="$(python3 -c 'from secrets import token_hex; from sys import argv; print(token_hex(int(argv[1])))' "$bytes")"
printf '%s:%s\n' "$guest" "$secret" | chpasswd
printf '%s\n' "$secret" > "$base/greeter/secret"
unset secret
printf '%s\n' native > "$base/greeter/stage"
chown "$greeter:$(id -gn "$greeter")" "$base/greeter/secret" "$base/greeter/stage"
chmod 0600 "$base/greeter/secret" "$base/greeter/stage"
cat > "$base/greetd.toml" <<'EOF'
[terminal]
vt = 1
switch = true

[general]
source_profile = false
runfile = "/run/melania-native-login/greetd.run"

[default_session]
command = "/usr/bin/python3 /mnt/melania-native-package/login-greeter.py"
user = "melania-vm-greeter"
EOF
# Stop the disposable guest's tty1 getty so two owners never touch the VT.
systemctl stop getty@tty1.service
systemctl mask --runtime getty@tty1.service >/dev/null
workload=finite
if [[ -f "$payload/login-workload" ]]; then
  case "$(cat "$payload/login-workload")" in
    persistent)
      [[ -f "$payload/login-measure.py" ]] || die invalid_authenticated_workload
      workload=persistent ;;
    startup-refusal)
      [[ ! -e "$payload/login-measure.py" && ! -e "$payload/previous.deb" ]] ||
        die startup_refusal_requires_single_package
      workload=startup-refusal ;;
    runtime-incomplete)
      [[ -f "$payload/login-runtime-witness.py" && ! -e "$payload/login-measure.py" &&
         ! -e "$payload/previous.deb" ]] || die runtime_incomplete_requires_single_package_and_witness
      workload=runtime-incomplete ;;
    packaged-preview)
      [[ "$graphical" == no && ! -e "$payload/previous.deb" &&
         -f "$payload/login-packaged-preview-session.sh" && -f "$payload/packaged-preview-shell.deb" &&
         "$(dpkg-deb -f "$payload/packaged-preview-shell.deb" Package)" == melania-packaged-preview-fixture &&
         "$(dpkg-deb -f "$payload/packaged-preview-shell.deb" Architecture)" == amd64 ]] ||
        die invalid_packaged_preview_workload
      if dpkg-query -W melania-packaged-preview-fixture >/dev/null 2>&1; then
        die packaged_preview_fixture_already_installed
      fi
      preview_shell_owned=1
      dpkg -i "$payload/packaged-preview-shell.deb" || die packaged_preview_fixture_install_failed
      workload=packaged-preview ;;
    graphical-lock)
      [[ "$graphical" == yes && ! -e "$payload/previous.deb" ]] ||
        die invalid_graphical_lock_workload
      workload=graphical-lock ;;
    *) die invalid_authenticated_workload ;;
  esac
fi
systemd-run --quiet --unit="$session_unit" --property=Type=simple   --property=KillMode=control-group --property=TimeoutStopSec=10   /usr/sbin/greetd --config "$base/greetd.toml"

publish_root_observation() {
  printf '%s\n' "$1" > "$base/.root-observation"
  chmod 0444 "$base/.root-observation"
  mv -T -- "$base/.root-observation" "$base/$2"
}

# Current logind can register the PAM user manager separately from the
# interactive login. Ignore only the positively identified seatless manager
# in the installed S3 test. Count unknown/failed lookups as candidates.
interactive_login_candidates() {
  local id props
  while read -r id; do
    if [[ -f "$payload/packaged-preview-s3" ]]; then
      [[ "$id" =~ ^[A-Za-z0-9]{1,64}$ ]] || return 1
      if props="$(loginctl show-session "$id" -p Class -p Service -p Seat -p VTNr --all)" &&
         grep -Fxq 'Class=manager' <<< "$props" &&
         grep -Fxq 'Service=systemd-user' <<< "$props" &&
         grep -Fxq 'Seat=' <<< "$props" &&
         grep -Fxq 'VTNr=0' <<< "$props"; then
        printf 'MELANIA_QEMU_DM_USER_MANAGER_SEPARATE=%s\n' "$id" >&2
        continue
      fi
    fi
    printf '%s\n' "$id"
  done < <(awk -v uid="$uid" '$2==uid {print $1}' "$registry")
}

if [[ "$workload" == startup-refusal || "$workload" == runtime-incomplete || "$workload" == graphical-lock || "$ordinary_lock" == yes ]]; then
  # Pin the old ID from logind, not from a log controlled by the session UID.
  initial_deadline=$((SECONDS+60))
  while :; do
    (( SECONDS < initial_deadline )) || die native_PAM_session_never_observed
    [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
    loginctl list-sessions --no-legend > "$registry" || die cannot_query_logind
    candidates="$(interactive_login_candidates)" || die unexpected_logind_session_identifier
    matches=()
    if [[ -n "$candidates" ]]; then mapfile -t matches <<< "$candidates"; fi
    (( ${#matches[@]} <= 1 )) || die ambiguous_native_PAM_session
    if (( ${#matches[@]} == 1 )); then
      old_id="${matches[0]}"
      [[ "$old_id" =~ ^[A-Za-z0-9]{1,64}$ ]] || die unsafe_native_session_id
      old_scope="$(loginctl show-session "$old_id" -p Scope --value)" || die cannot_query_native_scope
      if [[ "$(loginctl show-session "$old_id" -p Service --value)" == greetd &&
            "$(loginctl show-session "$old_id" -p Type --value)" == wayland &&
            "$(loginctl show-session "$old_id" -p Seat --value)" == seat0 &&
            "$(loginctl show-session "$old_id" -p VTNr --value)" == 1 &&
            "$(loginctl show-session "$old_id" -p Active --value)" == yes &&
            "$old_scope" == "session-$old_id.scope" &&
            "$(systemctl show "$old_scope" -p ActiveState --value)" == active &&
            "$(cat /sys/class/tty/tty0/active)" == tty1 ]]; then
        break
      fi
    fi
    sleep .2
  done
  printf 'MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_PINNED=%s seat0 vt1\n' "$old_id"
  publish_root_observation "$old_id" native-observed
  if [[ "$workload" == runtime-incomplete ]]; then
    cgroup="$(systemctl show "$old_scope" -p ControlGroup --value)" || die cannot_query_native_scope
    /usr/bin/python3 "$payload/login-runtime-witness.py" "$uid" "$old_id" "$cgroup" ||
      die native_runtime_not_independently_retired
  fi
  if [[ "$workload" == graphical-lock ]]; then
    # The same UID with a copied environment but outside the authenticated
    # login's logind scope must not inherit its admission observation.
    refusal_code=0
    outside_observed="$(/usr/bin/setpriv --reuid "$uid" --regid "$(id -g "$guest")" --clear-groups \
      /usr/bin/env -i XDG_SESSION_ID="$old_id" XDG_RUNTIME_DIR="/run/user/$uid" \
      "$native_command" --inspect-native-login 2>&1)" || refusal_code=$?
    [[ "$refusal_code" == 78 && "$outside_observed" == 'MELANIA_NATIVE_LOGIN_OBSERVATION_REFUSED=true' ]] ||
      die inherited_native_login_outside_authenticated_scope
    printf '%s\n' 'MELANIA_QEMU_DM_OUT_OF_SCOPE_NATIVE_OBSERVATION_REFUSED=true'
    if [[ -f "$payload/panel-opt-in" ]]; then
      bus_refusal_code=0
      outside_bus="$(/usr/bin/setpriv --reuid "$uid" --regid "$(id -g "$guest")" --clear-groups \
        /usr/bin/env -i XDG_SESSION_ID="$old_id" XDG_RUNTIME_DIR="/run/user/$uid" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" \
        "$native_command" --inspect-native-shell-bus 2>&1)" || bus_refusal_code=$?
      [[ "$bus_refusal_code" == 78 && "$outside_bus" == 'MELANIA_NATIVE_USER_BUS_BOUND=false' ]] ||
        die inherited_native_shell_bus_outside_authenticated_scope
      printf '%s\n' 'MELANIA_QEMU_DM_OUT_OF_SCOPE_NATIVE_USER_BUS_REFUSED=true'
    fi
    cgroup="$(systemctl show "$old_scope" -p ControlGroup --value)" || die cannot_query_graphical_scope
    log="$base/user/render.log"
    pending="$base/user/lock-pid"
    until [[ -f "$pending" && ! -L "$pending" ]]; do
      (( SECONDS < initial_deadline )) || die no_graphical_compositor_pid
      sleep .1
    done
    read -r pid < "$pending"
    [[ "$pid" =~ ^[1-9][0-9]*$ && "$cgroup" == */"$old_scope" ]] || die invalid_graphical_scope
    live_graphical() {
      [[ "$(readlink "/proc/$pid/exe")" == /usr/lib/melania-native-diagnostic/melania-native &&
        "$(stat -c %u "/proc/$pid")" == "$uid" &&
        "$(cat "/proc/$pid/cgroup")" == "0::$cgroup" &&
        "$(loginctl show-session "$old_id" -p Active --value)" == yes &&
        "$(cat /sys/class/tty/tty0/active)" == tty1 ]]
    }
    await_graphical() {
      local f=$1 pattern=$2 end=$((SECONDS+35))
      while ((SECONDS < end)); do
        live_graphical || die lost_installed_graphical_session
        [[ ! -L "$f" ]] || die unexpected_graphical_log_symlink
        if grep -Eq "$pattern" "$f" 2>/dev/null; then return; fi
        sleep .1
      done
      die "missing_graphical_marker: $pattern"
    }
    # Root alone owns the phase and credential. The installed compositor
    # receives credentials only from the registered virtual USB keyboard.
    exec {phase}<>"$phase_port"
    phase_expect() {
      local cmd=$1
      [[ "$(timeout 35 head -c 1 <&"$phase")" == "$cmd" ]] ||
        die "unexpected_graphical_host_phase: $cmd"
      live_graphical || die lost_graphical_scope_at_host_phase
    }
    wait_focus() {
      local expected=$1 end=$((SECONDS+35)) focused released
      while ((SECONDS < end)); do
        live_graphical || die lost_graphical_focus_scope
        focused="$(grep -Fxc 'MELANIA_NATIVE_QEMU_LIVE_LOCK_DIRECT_FOCUS=true' "$log" || true)"
        released="$(grep -c '^MELANIA_NATIVE_QEMU_LIVE_LOCK_CLICK pressed=false eligible=true accepted=true ' "$log" || true)"
        [[ "$focused" == "$expected" && "$released" == "$expected" ]] && return
        sleep .1
      done
      die expected_graphical_focus_missing
    }
    await_graphical "$base/user/native.log" "^MELANIA_NATIVE_LOGIN_OBSERVATION=${old_id} uid=${uid} seat=seat0 vt=1$"
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_OBSERVATION_MATCHED=true'
    await_graphical "$log" '^MELANIA_NATIVE_INSTALLED_RUNTIME_LOGIN_BOUND=true$'
    printf '%s\n' 'MELANIA_QEMU_DM_COMPOSITOR_PID_LOGIN_BOUND=true'
    native_bootstrap_mode=
    if [[ -f "$payload/panel-opt-in" ]]; then native_bootstrap_mode="$(cat "$payload/panel-opt-in")"; fi
    empty_shell_lock=no
    start_lock=no
    if [[ -f "$payload/desktop-pointer-opt-in" &&
          "$(cat "$payload/desktop-pointer-opt-in")" == START_LOCK_DISPOSABLE_QEMU ]]; then
      start_lock=yes
    fi
    if [[ "$native_bootstrap_mode" == INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ]]; then empty_shell_lock=yes; fi
    if [[ "$native_bootstrap_mode" == INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU || "$empty_shell_lock" == yes ]]; then
      await_graphical "$log" '^MELANIA_NATIVE_SHELL_BOOTSTRAP_KERNEL_PEER=true$'
      await_graphical "$log" '^MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true height=[0-9]{2}$'
      await_graphical "$log" '^MELANIA_NATIVE_RETAINED_PANEL_KMS_ACK=1 connector=[1-9][0-9]* slot=1$'
      shell_pid="$(sed -n 's/^MELANIA_NATIVE_SHELL_BOOTSTRAP_CHILD_PID=//p' "$log")"
      panel_height="$(sed -n 's/^MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true height=//p' "$log")"
      [[ "$shell_pid" =~ ^[1-9][0-9]*$ && "$panel_height" =~ ^[0-9]{2}$ &&
         "$(readlink "/proc/$shell_pid/exe")" == "$payload/melania-panel" &&
         "$(cat "/proc/$shell_pid/cgroup")" == "0::$cgroup" &&
         "$(awk '/^PPid:/{print $2}' "/proc/$shell_pid/status")" == "$pid" &&
         ! -e "$base/user/client.log" ]] || die installed_native_shell_not_compositor_owned
      bus_owner="$(/usr/bin/setpriv --reuid "$uid" --regid "$(id -g "$guest")" --clear-groups \
        /usr/bin/busctl --address="unix:path=/run/user/$uid/bus" --timeout=2 call \
        org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID \
        s org.melaniadesktop.Panel)" || die installed_native_shell_not_on_user_bus
      [[ "$bus_owner" == "u $shell_pid" ]] || die wrong_installed_native_shell_bus_owner
      if [[ -e "$payload/desktop-opt-in" ]]; then
        desktop_mode="$(cat "$payload/desktop-opt-in")"
        [[ ( "$empty_shell_lock" == no && "$desktop_mode" == YES_DISPOSABLE_QEMU ) ||
           ( "$empty_shell_lock" == yes && "$desktop_mode" == AUTH_DISPOSABLE_QEMU ) ]] ||
          die installed_desktop_mismatched_login_profile
        await_graphical "$log" '^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_KERNEL_PEER=true$'
        await_graphical "$log" '^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true width=1280 height=800$'
        await_graphical "$log" '^MELANIA_NATIVE_RETAINED_DESKTOP_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=2$'
        desktop_pid="$(sed -n 's/^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID=//p' "$log")"
        [[ "$desktop_pid" =~ ^[1-9][0-9]*$ && "$desktop_pid" != "$shell_pid" &&
           "$(readlink "/proc/$desktop_pid/exe")" == "$payload/melania-desktop-surface" &&
           "$(cat "/proc/$desktop_pid/cgroup")" == "0::$cgroup" &&
           "$(awk '/^PPid:/{print $2}' "/proc/$desktop_pid/status")" == "$pid" &&
           ! -e "$base/user/client.log" ]] || die installed_native_desktop_not_compositor_owned
        desktop_bus_owner="$(/usr/bin/setpriv --reuid "$uid" --regid "$(id -g "$guest")" --clear-groups \
          /usr/bin/busctl --address="unix:path=/run/user/$uid/bus" --timeout=2 call \
          org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID \
          s org.melaniadesktop.Desktop)" || die installed_native_desktop_not_on_user_bus
        [[ "$desktop_bus_owner" == "u $desktop_pid" ]] || die wrong_installed_native_desktop_bus_owner
        if [[ -e "$payload/desktop-pointer-opt-in" ]]; then
          await_graphical "$log" '^MELANIA_NATIVE_DESKTOP_POINTER_VIEWPORT=2304x(768|800)$'
          tablet_geometry="$(sed -n 's/^MELANIA_NATIVE_DESKTOP_POINTER_VIEWPORT=//p' "$log")"
          [[ "$tablet_geometry" =~ ^2304x(768|800)$ ]] || die ambiguous_native_desktop_pointer_viewport
          printf 'MELANIA_QEMU_DM_NATIVE_DESKTOP_POINTER_VIEWPORT=%s\n' "$tablet_geometry"
        fi
        printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_DESKTOP_STARTUP_READY=true'
      fi
      printf 'MELANIA_QEMU_DM_NATIVE_SHELL_HEIGHT=%s\n' "$panel_height"
      printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_READY=true'
      if [[ "$empty_shell_lock" != yes ]]; then
        if [[ -e "$payload/desktop-pointer-opt-in" &&
                "$(cat "$payload/desktop-pointer-opt-in")" == START_SEARCH_DISPOSABLE_QEMU ]]; then
          phase_expect F
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS=true$'
          printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SEARCH_FOCUSED=true'
          phase_expect H
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS=false$'
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=3$'
          printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SEARCH_HIDDEN=true'
        elif [[ -e "$payload/desktop-pointer-opt-in" &&
                "$(cat "$payload/desktop-pointer-opt-in")" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
          phase_expect F
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS=true$'
          printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SEARCH_FOCUSED=true'
          search_count=0
          for letter in 23 50 25 24 31 20 30 44 23 24 49 23; do
            phase_expect K
            search_count=$((search_count+1))
            end=$((SECONDS+8))
            while :; do
              live_graphical || die lost_settings_search_session
              mapfile -t search_edges < <(grep -F 'MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE ' "$log")
              if (( ${#search_edges[@]} >= 2*search_count )); then break; fi
              (( SECONDS < end )) || die "missing_settings_key_pair: $search_count"
              sleep .05
            done
            [[ ${#search_edges[@]} == "$((2*search_count))" &&
               "${search_edges[2*search_count-2]}" == "MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE code=$letter pressed=true visible=true" &&
               "${search_edges[2*search_count-1]}" == "MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE code=$letter pressed=false visible=true" ]] ||
              die "unexpected_settings_key_pair: $search_count"
            printf 'MELANIA_QEMU_DM_NATIVE_START_SETTINGS_LETTER=%02d\n' "$search_count"
          done
          phase_expect H
          await_graphical "$base/user/panel.log" '^MELANIA_QEMU_GTK_START_SETTINGS_QUERY_EXACT=true$'
          printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SETTINGS_QUERY_READY=true'
          phase_expect V
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE code=28 pressed=true visible=true$'
          await_graphical "$log" '^MELANIA_NATIVE_START_SETTINGS_KMS_ACK_PID=[1-9][0-9]*$'
          await_graphical "$log" '^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=3$'
          settings_pid="$(sed -n 's/^MELANIA_NATIVE_START_SETTINGS_KMS_ACK_PID=//p' "$log" | sort -u)"
          [[ "$settings_pid" =~ ^[1-9][0-9]*$ &&
             "$(readlink "/proc/$settings_pid/exe")" == "$payload/melania-settings" &&
             "$(cat "/proc/$settings_pid/cgroup")" == "0::$cgroup" &&
             "$(awk '/^PPid:/{print $2}' "/proc/$settings_pid/status")" == "$shell_pid" &&
             "$(stat -c %u "/proc/$settings_pid")" == "$uid" ]] ||
            die installed_settings_is_not_the_panel_child
          settings_bus_owner="$(/usr/bin/setpriv --reuid "$uid" --regid "$(id -g "$guest")" --clear-groups \
            /usr/bin/busctl --address="unix:path=/run/user/$uid/bus" --timeout=2 call \
            org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID \
            s org.melaniadesktop.Settings)" || die installed_settings_not_on_user_bus
          [[ "$settings_bus_owner" == "u $settings_pid" ]] || die installed_settings_bus_owner_mismatch
          printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_SETTINGS_VISIBLE=true'
        fi
        phase_expect Q
        exec {phase}>&-
        publish_root_observation "$old_id" shell-startup-complete
      fi
    else
      await_graphical "$base/user/client.log" '^MELANIA_QEMU_LIVE_LOCK_CLIENT_HELD=true$'
      await_graphical "$log" '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=12 generation=[1-9][0-9]*$'
      if [[ -f "$payload/panel-opt-in" ]]; then
        printf '%s\n' 'MELANIA_QEMU_DM_RETAINED_PANEL_BASE_READY=true'
        phase_expect P
        publish_root_observation "$old_id" start-retained-panel
        await_graphical "$base/user/native.log" '^MELANIA_NATIVE_USER_BUS_BOUND=true$'
        await_graphical "$base/user/native.log" '^MELANIA_QEMU_DM_RETAINED_PANEL_USER_BUS_PID_BOUND=true$'
        printf '%s\n' 'MELANIA_QEMU_DM_RETAINED_PANEL_NATIVE_USER_BUS_VERIFIED=true'
        await_graphical "$base/user/panel.log" '^MELANIA_PANEL_STAGE=taskbar_presented ms=[0-9]+$'
        await_graphical "$log" '^MELANIA_NATIVE_RETAINED_PANEL_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=3$'
        panel_height="$(awk '
          /^MELANIA_NATIVE_RETAINED_PANEL_CONFIGURE_ACK serial=[1-9][0-9]* width=1280 height=[0-9][0-9]$/ {
            split($NF, extent, "="); height=extent[2]
          }
          /^MELANIA_NATIVE_RETAINED_PANEL_KMS_ACK=/ {print height; exit}
        ' "$log")"
        [[ "$panel_height" =~ ^[0-9]{2}$ ]] && ((panel_height >= 40 && panel_height <= 80)) ||
          die installed_panel_has_no_acknowledged_height
        printf 'MELANIA_QEMU_DM_RETAINED_PANEL_HEIGHT=%s\n' "$panel_height"
      fi
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_DESKTOP_READY=true'
      phase_expect B
      wait_focus 1
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_BASELINE_CLICK_FOCUSED=true'
      await_graphical "$base/user/client.log" '^MELANIA_QEMU_LIVE_LOCK_CLIENT_BASELINE_KEYS=true$'
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_ORDINARY_FUNCTION_KEY state=Released current_seat=true$'
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_BASELINE_KEYS_READY=true'
    fi
    if [[ "$native_bootstrap_mode" != INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ]]; then
      if [[ "$start_lock" == yes ]]; then
        phase_expect O
        start_connector="$(sed -n 's/^MELANIA_NATIVE_RETAINED_PANEL_KMS_ACK=1 connector=\([1-9][0-9]*\) slot=1$/\1/p' "$log")"
        [[ "$empty_shell_lock" == yes && "$start_connector" =~ ^[1-9][0-9]*$ ]] ||
          die installed_start_lock_panel_connector_unverified
        await_graphical "$log" "^MELANIA_NATIVE_RETAINED_START_KMS_ACK=[1-9][0-9]* connector=${start_connector} slot=3$"
        printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_LOCK_OPEN_CONFIRMED=true'
      fi
      phase_expect L
      # Each edge is sent only after the previous real guest edge was observed.
      # This removes USB polling and host/guest scheduling from chord ordering.
      for spec in 'META_DOWN 1 Forward' 'LETTER_DOWN 1 Consume' 'LETTER_UP 0 Consume' 'META_UP 0 Request'; do
        read -r edge count action <<< "$spec"
        await_graphical "$log" "^MELANIA_NATIVE_QEMU_SHORTCUT_EDGE=${edge} registered=true fixture=true count=${count} action=${action}$"
        printf 'MELANIA_QEMU_LIVE_LOCK_SHORTCUT_EDGE_%s=true\n' "$edge"
      done
      # This installed lane must be driven by the registered USB keyboard.
      # No signal fallback is available; require the compositor's receipt.
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_LOCAL_SHORTCUT=true$'
      if [[ "$empty_shell_lock" != yes ]]; then
        await_graphical "$base/user/client.log" '^MELANIA_QEMU_LIVE_LOCK_CLIENT_SHORTCUT_MODIFIER_PAIR=true$'
      fi
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_LOCAL_SHORTCUT_OBSERVED=true'
      for marker in 'HOLD_VERIFIED=true' 'STATE_PUBLISHED=true' 'GRAPHICAL_FRONTS=true'; do
        await_graphical "$log" "^MELANIA_NATIVE_QEMU_LIVE_LOCK_${marker}$"
      done
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_BRIDGE_FRAME=[1-9][0-9]*$'
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_GRAPHICAL_READY=true'
      phase_expect C
      read -r credential < "$base/greeter/secret"
      [[ "$credential" =~ ^[0-9a-f]{24}$ ]] || die invalid_graphical_fixture_credential
      printf '%s\n' "$credential" >&"$phase"
      unset credential
      for marker in 'PAM_DENIED=true' 'GRAPHICAL_REJECTED_FRONTS=true'; do
        await_graphical "$log" "^MELANIA_NATIVE_QEMU_LIVE_LOCK_${marker}$"
      done
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_REJECTED_BRIDGE_FRAME=[1-9][0-9]*$'
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_DENIED_READY=true'
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_DESKTOP_RESTORED=true$'
      await_graphical "$log" '^MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_RESTORED=true$'
      printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_RESTORED_READY=true'
      if [[ "$empty_shell_lock" != yes ]]; then
        phase_expect K
        wait_focus 2
        printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_RESTORED_CLICK_FOCUSED=true'
        await_graphical "$base/user/client.log" '^MELANIA_QEMU_LIVE_LOCK_CLIENT_RESTORED_KEYS=true$'
        printf '%s\n' 'MELANIA_QEMU_LIVE_LOCK_RESTORED_KEYS_READY=true'
      fi
      if [[ "$start_lock" == yes ]]; then
        phase_expect R
        await_graphical "$log" "^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=[1-9][0-9]* connector=${start_connector} slot=3$"
        awk '
          /^MELANIA_NATIVE_START_PANEL_LEFT_BUTTON=true x=[0-9]+ y=[0-9]+$/ {p++}
          /^MELANIA_NATIVE_START_PANEL_LEFT_BUTTON=false x=[0-9]+ y=[0-9]+$/ {u++}
          /^MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_RESTORED=true$/ {r=NR}
          /^MELANIA_NATIVE_RETAINED_START_REMOVED_KMS_ACK=/ {d=NR;c++}
          /^MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE / {k++}
          END {exit !(p==2 && u==2 && c==1 && r && r<d && !k)}
        ' "$log" || die installed_start_lock_unverified_pointer_and_retirement
        printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_START_LOCK_RETIRED=true'
      fi
      phase_expect Q
      exec {phase}>&-
      if [[ "$empty_shell_lock" == yes ]]; then
        publish_root_observation "$old_id" shell-startup-complete
      else
        publish_root_observation "$old_id" lock-complete
      fi
    fi
  fi
  if [[ "$ordinary_lock" == yes ]]; then
    ordinary_single=no
    cgroup="$(systemctl show "$old_scope" -p ControlGroup --value)" || die ordinary_lock_no_scope
    if [[ -f "$payload/packaged-preview-mixed-scale" && ! -L "$payload/packaged-preview-mixed-scale" ]]; then
      case "$(cat "$payload/packaged-preview-mixed-scale")" in
        mixed-scale-generic-display-single-lock-revert|mixed-scale-generic-display-single-lock-active-revert|mixed-scale-generic-display-single-lock-s3-revert)
          [[ "$(stat -c '%u:%a' "$payload/packaged-preview-mixed-scale")" == 0:444 &&
             -f "$payload/packaged-preview-outputs" && ! -L "$payload/packaged-preview-outputs" &&
             "$(stat -c '%u:%a' "$payload/packaged-preview-outputs")" == 0:444 &&
             "$(cat "$payload/packaged-preview-outputs")" == 1 &&
             "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-outputs$' "$payload/SHA256SUMS")" == 1 &&
             "$(sha256sum < "$payload/packaged-preview-outputs" | cut -d' ' -f1)" == \
               "$(grep -E '^[a-f0-9]{64}  packaged-preview-outputs$' "$payload/SHA256SUMS" | cut -d' ' -f1)" ]] ||
            die ordinary_single_untrusted_output_count
          ordinary_single=yes
          ;;&
        mixed-scale-generic-display-lock-revert|mixed-scale-generic-display-lock-active-revert|mixed-scale-generic-display-single-lock-revert|mixed-scale-generic-display-single-lock-active-revert)
          virtual_keyboards=0
          for keyboard in /sys/class/input/event*/device; do
            [[ -f "$keyboard/name" && -f "$keyboard/id/bustype" ]] || continue
            if [[ "$(cat "$keyboard/name")" == 'QEMU Virtio Keyboard' &&
                  "$(cat "$keyboard/id/bustype")" == 0006 ]]; then
              virtual_keyboards=$((virtual_keyboards+1))
            fi
          done
          [[ "$virtual_keyboards" == 1 ]] || die ordinary_lock_virtio_keyboard_not_observed
          printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_ROOT_VIRTIO_KEYBOARD=true
          ;;
      esac
    fi
    log="$base/user/render.log"
    pending="$base/user/ordinary-lock-pid"
    # The 60s initial deadline is only for the independently observed PAM
    # login. The packaged session then verifies panel (45s), desktop (25s)
    # and the exact portal children with bounded broker calls before it
    # publishes the renderer PID. Give that separate authenticated
    # startup phase a fixed budget, never replenish it on activity.
    renderer_deadline=$((SECONDS+100))
    while [[ ! -f "$pending" || -L "$pending" ]]; do
      ((SECONDS < renderer_deadline)) || die ordinary_lock_no_renderer
      systemctl is-active --quiet "$old_scope" || die ordinary_lock_startup_scope_retired
      [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
      if grep -Fqs MELANIA_QEMU_DM_SESSION_FAIL= "$base/user/native.log"; then
        die ordinary_lock_startup_session_failed
      fi
      sleep .1
    done
    read -r pid < "$pending"
    [[ "$pid" =~ ^[1-9][0-9]*$ && "$cgroup" == */"$old_scope" ]] || die ordinary_lock_invalid_scope
    ordinary_live() {
      [[ "$(readlink "/proc/$pid/exe")" == /usr/lib/melania-native-diagnostic/melania-native ]] || die ordinary_lock_lost_renderer
      [[ "$(stat -c %u "/proc/$pid")" == "$uid" ]] || die ordinary_lock_wrong_uid
      [[ "$(cat "/proc/$pid/cgroup")" == "0::$cgroup" ]] || die ordinary_lock_wrong_cgroup
      [[ "$(loginctl show-session "$old_id" -p Active --value)" == yes ]] || die ordinary_lock_inactive_session
      [[ "$(cat /sys/class/tty/tty0/active)" == tty1 ]] || die ordinary_lock_wrong_vt
    }
    ordinary_check_original_single() {
      [[ "$ordinary_single" == yes ]] || return 0
      ordinary_live
      local connector total=0
      for connector in /sys/class/drm/card0-*; do
        [[ -f "$connector/status" && -f "$connector/enabled" ]] || continue
        if [[ "$(cat "$connector/status")" == connected && "$(cat "$connector/enabled")" == enabled ]]; then
          [[ "${connector##*/}" == card0-Virtual-1 ]] || die ordinary_single_foreign_active_connector
          total=$((total+1))
        fi
      done
      [[ "$total" == 1 && ! -L "$log" ]] &&
        grep -Fxq MELANIA_NATIVE_INSTALLED_ORIGINAL_DISPLAY_COUNT=1 "$log" ||
        die ordinary_single_live_cohort_not_verified
    }
    # Diagnostic only: this child has no route to a compositor receipt.
    # Run the installed verifier as the same UID/GID and with the process's
    # no-new-privileges setting. Print only a bounded outcome, not the input.
    ordinary_pam_control() {
      local phase_name=$1 nnp result
      local -a privilege=()
      ordinary_live
      nnp="$(awk '$1 == "NoNewPrivs:" {print $2}' "/proc/$pid/status")"
      case "$nnp" in
        0) ;;
        1) privilege+=(--no-new-privs) ;;
        *) die ordinary_s3_pam_control_privilege_unknown ;;
      esac
      result=not_accepted
      if python3 - "$base/greeter/secret" "$uid" "$(id -g "$guest")" "${privilege[@]}" <<'PYAUTH'
import re
import subprocess
import sys
from pathlib import Path

try:
    password = Path(sys.argv[1]).read_bytes()
    if not re.fullmatch(rb"[0-9a-f]{24}\n", password):
        raise ValueError()
    verifier = "/usr/libexec/melania/pam-verifier"
    print("MELANIA_QEMU_PAM_CONTROL_BINARY_DIAGNOSTIC=" +
          ("yes" if b"MELANIA_PAM_FIXTURE_STAGE=entered" in Path(verifier).read_bytes() else "no"))
    result = subprocess.run(
        ["/usr/bin/setpriv", "--reuid", sys.argv[2], "--regid", sys.argv[3],
         "--init-groups", *sys.argv[4:], "--", verifier],
        input=(24).to_bytes(2, "big") + password[:-1],
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        env={}, cwd="/", timeout=4, check=False,
    )
    # Do not publish stderr, including unexpected infrastructure errors.
    authorized = {b"identity", b"lookup", b"frame", b"profile", b"start", b"authenticate", b"account",
                  b"entered", b"conversation_or_identity", b"account_identity", b"cleanup"}
    prefix = b"MELANIA_PAM_FIXTURE_STAGE="
    notes = [line[len(prefix):] for line in result.stderr.splitlines() if line.startswith(prefix)]
    for note in notes:
        if note in authorized:
            print("MELANIA_QEMU_PAM_CONTROL_STAGE=" + note.decode("ascii"))
    print(f"MELANIA_QEMU_PAM_CONTROL_EXIT={result.returncode}")
    if result.returncode and not notes:
        stderr = result.stderr.lower()
        reason = "no_fixture_stage"
        if b"glibc_" in stderr or b"error while loading shared libraries" in stderr:
            reason = "runtime_loader"
        elif b"setpriv:" in stderr:
            reason = "setpriv"
        print("MELANIA_QEMU_PAM_CONTROL_STAGE=" + reason)
    sys.exit(0 if result.returncode == 0 else 1)
except subprocess.TimeoutExpired:
    print("MELANIA_QEMU_PAM_CONTROL_STAGE=timeout")
    sys.exit(1)
except (ValueError, OSError, subprocess.SubprocessError):
    print("MELANIA_QEMU_PAM_CONTROL_STAGE=control_setup")
    sys.exit(1)
PYAUTH
      then
        result=accepted
      fi
      ordinary_live
      printf 'MELANIA_QEMU_ORDINARY_LOCK_S3_PAM_CONTROL_%s=%s\n' "$phase_name" "$result"
    }
    ordinary_wait() {
      local f=$1 marker=$2 budget=${3:-25}
      local end=$((SECONDS+budget))
      while ((SECONDS < end)); do
        ordinary_live || die ordinary_lock_lost_scope
        [[ ! -L "$f" ]] || die ordinary_lock_untrusted_log
        if grep -Fqx "$marker" "$f" 2>/dev/null; then return; fi
        sleep .1
      done
      die "ordinary_lock_missing_marker: $marker"
    }
    ordinary_neutral_ready() {
      local expected=$1 end=$((SECONDS+15)) seen
      while ((SECONDS < end)); do
        ordinary_live || die ordinary_lock_lost_scope
        [[ ! -L "$log" ]] || die ordinary_lock_untrusted_log
        seen="$(grep -Fxc MELANIA_NATIVE_PROTECTED_KEYBOARD_NEUTRAL_RELEASE=true "$log" 2>/dev/null || true)"
        [[ "$seen" =~ ^[0-9]+$ ]] || die ordinary_lock_invalid_neutral_receipt
        if [[ "$seen" == "$expected" ]]; then return; fi
        ((seen < expected)) || die ordinary_lock_unexpected_neutral_receipts
        sleep .1
      done
      die ordinary_lock_neutral_release_missing
    }
    exec {phase}<>"$phase_port"
    # This first stage includes GTK startup and six actual KMS frames under TCG.
    # Keep the interactive phase budgets and required receipts unchanged.
    ordinary_wait "$base/user/client.log" MELANIA_QEMU_PACKAGED_APP_HELD_AFTER_6=true 80
    if [[ "$ordinary_single" == yes ]]; then
      ordinary_check_original_single
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_ORIGINAL_OUTPUT_COUNT=1
    fi
    printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_APP_READY=true
    ordinary_wait "$base/user/client.log" MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F7=true
    printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_APP_FOCUSED=true
    awake_s3=no
    if [[ -e "$payload/packaged-preview-s3-awake" ]]; then
      [[ -f "$payload/packaged-preview-s3" && -f "$payload/packaged-preview-s3-awake" &&
         ! -L "$payload/packaged-preview-s3-awake" &&
         "$(stat -c '%u:%a' "$payload/packaged-preview-s3-awake")" == 0:444 &&
         "$(cat "$payload/packaged-preview-s3-awake")" == before-lock &&
         "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-s3-awake$' "$payload/SHA256SUMS")" == 1 ]] ||
        die ordinary_s3_awake_untrusted_payload
      ! grep -Fxq MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true "$log" ||
        die ordinary_s3_awake_already_locked
      awake_s3=yes
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_AWAKE_READY=true
    else
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true
      ordinary_check_original_single
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_PROMPT_READY=true
    fi
    if [[ -e "$payload/packaged-preview-s3" ]]; then
      [[ -f "$payload/packaged-preview-s3" && ! -L "$payload/packaged-preview-s3" &&
         "$(stat -c '%u:%a' "$payload/packaged-preview-s3")" == 0:444 &&
         "$(cat "$payload/packaged-preview-s3")" == deep &&
         "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-s3$' "$payload/SHA256SUMS")" == 1 ]] ||
        die ordinary_s3_untrusted_payload
      ordinary_pam_control BEFORE
      # The one-use virtio channel is closed before S3. Only
      # the non-secret control messages cross the legacy UART.
      credential_port=/dev/virtio-ports/org.melania.wake-credential
      modprobe virtio_console
      for _ in $(seq 1 50); do [[ -c "$credential_port" ]] && break; sleep .1; done
      [[ -c "$credential_port" && "$(stat -Lc '%u' "$credential_port")" == 0 ]] ||
        die ordinary_s3_credential_port_missing
      chmod 0600 "$credential_port" || die ordinary_s3_credential_port_permissions
      exec {credential_fd}<>"$credential_port"
      [[ "$(timeout 25 head -c 1 <&"$credential_fd")" == C ]] && ordinary_live ||
        die ordinary_s3_initial_credential_phase_invalid
      read -r credential < "$base/greeter/secret"
      [[ "$credential" =~ ^[0-9a-f]{24}$ ]] || die ordinary_lock_credential_invalid
      printf '%s\n' "$credential" >&"$credential_fd"
      unset credential
      exec {credential_fd}>&-
      [[ "$(timeout 25 head -c 1 <&"$phase")" == S ]] && ordinary_live || die ordinary_s3_wrong_phase
      grep -qw deep /sys/power/mem_sleep && grep -qw mem /sys/power/state || die ordinary_s3_unsupported
      printf '%s\n' deep > /sys/power/mem_sleep || die ordinary_s3_mode_failed
      grep -Fq '[deep]' /sys/power/mem_sleep || die ordinary_s3_wrong_mode
      counter=/sys/power/suspend_stats/success
      before="$(cat "$counter")" || die ordinary_s3_no_kernel_counter
      [[ "$before" =~ ^[0-9]{1,9}$ ]] || die ordinary_s3_bad_kernel_counter
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_ENTER=true
      # Exercise the real session authority, not a sysfs entry that
      # bypasses logind's PrepareForSleep and delay inhibitor.
      busctl --system --timeout=12s call org.freedesktop.login1 /org/freedesktop/login1 \
        org.freedesktop.login1.Manager Suspend b false || die ordinary_s3_logind_request_failed
      # The logind request can return before the kernel has suspended.
      # Require one completed kernel transition, in addition to host QMP.
      after=$((10#$before + 1))
      until [[ "$(cat "$counter")" == "$after" ]]; do
        [[ "${resume_deadline:-}" ]] || resume_deadline=$((SECONDS+75))
        ((SECONDS < resume_deadline)) || die ordinary_s3_kernel_did_not_return
        sleep .2
      done
      if [[ "$awake_s3" == yes ]]; then
        ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_AWAKE_INPUT_FENCED=true
        ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_AWAKE_PROTECTED_RETIREMENT=true
        printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_AWAKE_PROTECTED_RETIREMENT=true
      fi
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_RETURNED=true
    fi
    if [[ -f "$payload/packaged-preview-s3" ]]; then
      end=$((SECONDS+12))
      until grep -Eq '^MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_KEYBOARDS_FENCED=[1-9][0-9]*$' "$log"; do
        (( SECONDS < end )) && ordinary_live || die ordinary_s3_fresh_keyboard_not_observed
        sleep .1
      done
      ordinary_pam_control AFTER
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_INPUT_FENCED=true
      # The compositor's own log is not streamed to the host. Relay only
      # this exact, credential-free receipt while the process is still live.
      end=$((SECONDS+23))
      until grep -Fxq 'MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_KEY_OBSERVED=true' "$log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_KEYBOARD_BOUND=true' "$log"; do
        (( SECONDS < end )) && ordinary_live || die ordinary_s3_protected_key_not_observed
        sleep .1
      done
      ordinary_live || die ordinary_s3_protected_session_exited
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_PROTECTED_KEY=true
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_READY=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_AUTH_READY=true
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_AUTH_DENIED=true
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_RETRY_READY=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_AUTH_RETRY_READY=true
    fi
    if [[ -f "$payload/packaged-preview-s3" ]]; then
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true
      ordinary_check_original_single
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_NORMAL_READY=true
      [[ "$(timeout 20 head -c 1 <&"$phase")" == R ]] ||
        die ordinary_s3_original_scanouts_not_observed
      ordinary_wait "$base/user/client.log" MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_ORIGINAL_KEY_READY=true
      ordinary_wait "$base/user/client.log" MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_WAKE_POINTER=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_S3_ORIGINAL_POINTER_READY=true
    else
      [[ "$(timeout 25 head -c 1 <&"$phase")" == C ]] && ordinary_live ||
        die ordinary_lock_credential_phase_invalid
      read -r credential < "$base/greeter/secret"
      [[ "$credential" =~ ^[0-9a-f]{24}$ ]] || die ordinary_lock_credential_invalid
      printf '%s\n' "$credential" >&"$phase"
      unset credential
      # Host QMP sends every HID edge separately. Bound delivery apart
      # from the real PAM result; an ACK is never a PAM receipt.
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_CREDENTIAL_CHANNEL_READY=true
      if [[ "${virtual_keyboards:-0}" == 1 ]]; then
        ordinary_neutral_ready 1
        printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_NEUTRAL_FIRST_READY=true
      fi
      [[ "$(timeout 60 head -c 1 <&"$phase")" == W ]] && ordinary_live ||
        die ordinary_lock_wrong_key_delivery_not_observed
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_LOCK_REJECTED_REARMED=true
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_REJECTED_READY=true
      if [[ "${virtual_keyboards:-0}" == 1 ]]; then
        ordinary_neutral_ready 2
        printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_NEUTRAL_RETRY_READY=true
      fi
      [[ "$(timeout 60 head -c 1 <&"$phase")" == R ]] && ordinary_live ||
        die ordinary_lock_correct_key_delivery_not_observed
      ordinary_wait "$log" MELANIA_NATIVE_INSTALLED_LOCK_DESKTOP_RESTORED=true
      ordinary_check_original_single
      printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_RESTORED_READY=true
    fi
    exec {phase}>&-
    # The combined display workload deliberately performs another real
    # scale trial and 12-frame completion after PAM unlock. Starting the
    # scope-retirement timer at unlock races that required live workload
    # and its exact portal/DRM cleanup. Wait for the session's fully
    # checked release receipt, then independently prove logind retirement.
    if [[ -f "$payload/packaged-preview-mixed-scale" &&
          ! -L "$payload/packaged-preview-mixed-scale" ]]; then
      case "$(cat "$payload/packaged-preview-mixed-scale")" in
        mixed-scale-generic-display-lock-revert|mixed-scale-generic-display-lock-active-revert|mixed-scale-generic-display-lock-s3-revert|mixed-scale-generic-display-kept-lock-s3-revert|mixed-scale-generic-display-kept-raw-lock-s3-revert|mixed-scale-generic-display-kept-raw-both-lock-s3-revert|mixed-scale-generic-display-xwayland-lock-s3-revert|mixed-scale-generic-display-single-lock-revert|mixed-scale-generic-display-single-lock-active-revert|mixed-scale-generic-display-single-lock-s3-revert)
          post_unlock_deadline=$((SECONDS+85))
          until [[ ! -L "$base/user/native.log" ]] &&
                grep -Fxq MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true "$base/user/native.log"; do
            ((SECONDS < post_unlock_deadline)) || die combined_lock_post_unlock_workload_not_released
            [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
            if grep -Fqs MELANIA_QEMU_DM_SESSION_FAIL= "$base/user/native.log"; then
              die combined_lock_post_unlock_session_failed
            fi
            sleep .1
          done
          printf '%s\n' MELANIA_QEMU_ORDINARY_LOCK_POST_UNLOCK_RELEASE_OBSERVED=true
          ;;
      esac
    fi
  fi
  retirement_deadline=$((SECONDS+25))
  while :; do
    (( SECONDS < retirement_deadline )) || die native_scope_did_not_retire
    loginctl list-sessions --no-legend > "$registry" || die cannot_query_logind
    scope_snapshot="$(systemctl list-units --type=scope --all --plain --no-legend --no-pager "$old_scope")" ||
      die cannot_query_native_scope
    if ! awk -v id="$old_id" -v uid="$uid" '$1==id || $2==uid {found=1} END {exit !found}' "$registry" &&
       ! awk -v unit="$old_scope" '$1==unit && $3!="inactive" {found=1} END {exit !found}' <<< "$scope_snapshot"; then
      break
    fi
    sleep .2
  done
  printf 'MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_GONE=%s\n' "$old_id"
  if [[ "$workload" == runtime-incomplete ]]; then
    [[ -f "$base/user/native.log" && ! -L "$base/user/native.log" &&
       "$(grep -Fxc "MELANIA_QEMU_DM_NATIVE_RUNTIME_INCOMPLETE=1 id=$old_id frames=12/24" "$base/user/native.log")" == 1 ]] ||
      die missing_expected_runtime_failure
  fi
  publish_root_observation "$old_id" fresh-login-authorized
fi
# The authenticated workload has its own explicit bounds; keep the
# already-tested finite login deadline and false-release policy unchanged.
window=210
[[ "$workload" != persistent ]] || window=350
deadline=$((SECONDS+window))
until grep -Eq '^GREETER_ACTIVE stage=done pid=[0-9]+$' "$base/greeter/trace" 2>/dev/null; do
  (( SECONDS < deadline )) || die two_login_sessions_did_not_return_to_greeter
  if [[ "$installed_withdrawal" != no ]]; then
    log="$base/user/client.log"
    render="$base/user/render.log"
    first=/sys/class/drm/card0-Virtual-1
    second=/sys/class/drm/card0-Virtual-2
    if [[ "$installed_withdrawal" == primary || "$selected_survivor" == yes ]]; then
      first=/sys/class/drm/card0-Virtual-2
      second=/sys/class/drm/card0-Virtual-1
    fi
    if [[ "$withdrawal_fence_requested" == no && -f "$log" && ! -L "$log" ]] &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true' "$log"; then
      witness=withdrawal-fence
      value=installed-topology-withdrawal
      if [[ "$installed_withdrawal" == app-race ]]; then witness=withdrawal-app-race; value=installed-withdrawal-app-race; fi
      if [[ "$installed_withdrawal" == shell-race ]]; then witness=withdrawal-shell-race; value=installed-withdrawal-shell-race; fi
      printf '%s\n' "$value" > "$base/.$witness"
      chmod 0444 "$base/.$witness"
      mv -T -- "$base/.$witness" "$base/$witness"
      withdrawal_fence_requested=yes
    fi
    if [[ "$withdrawal_armed" == no && "$withdrawal_fence_requested" == yes &&
          -f "$log" && ! -L "$log" && -f "$render" && ! -L "$render" ]] &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true' "$log"; then
      case "$installed_withdrawal" in
        app-race|shell-race)
          if [[ "$installed_withdrawal" == app-race ]]; then
            race_marker='^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_RACE_HELD sequence=[1-9][0-9]* slot=[3-9][0-9]*$'
          else
            race_marker='^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SHELL_RACE_HELD sequence=[1-9][0-9]* slot=[12]$'
          fi
          if [[ "$(grep -Ec "$race_marker" "$render")" != 1 ]]; then sleep .1; continue; fi
          race_sequence="$(grep -E "$race_marker" "$render" | sed -n 's/^.* sequence=\([1-9][0-9]*\) slot=[0-9]*$/\1/p')"
          [[ "$race_sequence" =~ ^[1-9][0-9]*$ ]] || die installed_withdrawal_race_invalid_identity
          if [[ "$(grep -Ec "^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=$race_sequence generation=[1-9][0-9]*$" "$render")" != 1 ]]; then
            sleep .1; continue
          fi
          ;;
        *)
          if ! grep -Fxq 'MELANIA_NATIVE_INSTALLED_TOPOLOGY_WITHDRAWAL_SETTLED_FENCE=true' "$render"; then
            sleep .1; continue
          fi
          ;;
      esac
      if [[ "$installed_withdrawal" == preview ]]; then
        candidate_scales=120,150
        if [[ "$active_geometry" != no ]]; then
          candidate_scales=120,120
          grep -Eq "^MELANIA_QEMU_PACKAGED_ACTIVE_GEOMETRY_WIRE=$active_geometry connector=[1-9][0-9]* width=[1-9][0-9]* height=[1-9][0-9]* refresh_millihz=[1-9][0-9]* transform=(270|0)$" "$log" ||
            die installed_active_geometry_missing_actual_wire
        fi
        [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=$candidate_scales roles=4" "$render")" == 1 &&
           "$(grep -Ec '^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ACTIVE_TRIAL generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$log")" == 1 ]] &&
          ! grep -Fq 'MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=4' "$render" ||
          die installed_active_withdrawal_already_decided
      else
        [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=$topology_scene_roles" "$render")" == 1 ]] ||
          die installed_idle_withdrawal_not_settled
      fi
      [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true' "$log")" == 1 &&
         "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
         "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == enabled &&
         "$(cat /sys/class/tty/tty0/active)" == tty1 ]] ||
        die installed_withdrawal_original_real_connectors_not_verified
      if [[ "$installed_withdrawal" == shell-race ]]; then
        # The real shell flight and actual old KMS receipt are already
        # independently verified. Stop the bounded GTK redraw trigger
        # before asking the host to unplug; do not make a new frame.
        printf '%s\n' 'installed-withdrawal-shell-race-stop' > "$base/.withdrawal-shell-race-stop"
        chmod 0444 "$base/.withdrawal-shell-race-stop"
        mv -T -- "$base/.withdrawal-shell-race-stop" "$base/withdrawal-shell-race-stop"
      fi
      withdrawal_armed=yes
      withdrawal_deadline=$((SECONDS+22))
      printf '%s\n' 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_HOST_READY=true'
    fi
    if [[ "$selected_survivor_shell_probe" == yes && "$withdrawal_armed" == yes &&
          "$shell_probe_requested" == no && -f "$render" && ! -L "$render" ]] &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_PROBE_WAITING=true' "$render"; then
      # Real connector physically disconnected independently of the compositor;
      # its enabled state may remain until the subsequent real KMS detach.
      [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
         "$(cat "$second/status")" == disconnected &&
         "$(cat /sys/class/tty/tty0/active)" == tty1 ]] ||
        die selected_survivor_shell_probe_not_real_connector
      printf '%s\n' installed-withdrawal-shell-race > "$base/.withdrawal-shell-race"
      chmod 0444 "$base/.withdrawal-shell-race"
      mv -T -- "$base/.withdrawal-shell-race" "$base/withdrawal-shell-race"
      shell_probe_requested=yes
      printf '%s\n' MELANIA_QEMU_PACKAGED_SELECTED_SURVIVOR_SHELL_ROOT_REDRAW=true
    fi
    if [[ "$selected_survivor_shell_probe" == yes && "$shell_probe_requested" == yes &&
          "$shell_probe_stopped" == no && -f "$render" && ! -L "$render" ]] &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_PROBE_PARKED_BEFORE_KMS=true' "$render"; then
      printf '%s\n' installed-withdrawal-shell-race-stop > "$base/.withdrawal-shell-race-stop"
      chmod 0444 "$base/.withdrawal-shell-race-stop"
      mv -T -- "$base/.withdrawal-shell-race-stop" "$base/withdrawal-shell-race-stop"
      shell_probe_stopped=yes
    fi
    if [[ "$withdrawal_armed" == yes && "$withdrawal_disconnected" == no ]]; then
      (( SECONDS < withdrawal_deadline )) || die installed_withdrawal_root_readback_expired
      [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled ]] ||
        die installed_withdrawal_surviving_connector_changed
      if [[ "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]]; then
        withdrawal_disconnected=yes
        printf '%s\n' 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ROOT_DISCONNECTED=true'
      fi
    fi
    if [[ "$installed_withdrawal" == reconnect && "$withdrawal_disconnected" == yes &&
          "$reconnect_fence_requested" == no && -f "$log" && ! -L "$log" ]] &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ARMED=true' "$log"; then
      printf '%s\n' 'installed-topology-reconnect' > "$base/.reconnect-fence"
      chmod 0444 "$base/.reconnect-fence"
      mv -T -- "$base/.reconnect-fence" "$base/reconnect-fence"
      reconnect_fence_requested=yes
    fi
    if [[ "$installed_withdrawal" == reconnect && "$withdrawal_disconnected" == yes &&
          "$reconnect_armed" == no && "$reconnect_fence_requested" == yes &&
          -f "$log" && ! -L "$log" && -f "$render" && ! -L "$render" ]] &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_TOPOLOGY_RECONNECT_SETTLED_FENCE=true' "$render" &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ARMED=true' "$log"; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ARMED=true' "$log")" == 1 &&
         "$(grep -Ec '^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RENDERER_REJOINED survivor=[0-9]+ removed=[0-9]+$' "$render")" == 1 &&
         "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
         "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled &&
         "$(cat /sys/class/tty/tty0/active)" == tty1 ]] ||
        die installed_reconnect_original_real_survivor_not_verified
      reconnect_armed=yes
      reconnect_deadline=$((SECONDS+22))
      printf '%s\n' 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_HOST_READY=true'
    fi
    if [[ "$reconnect_armed" == yes && "$reconnect_connected" == no ]]; then
      (( SECONDS < reconnect_deadline )) || die installed_reconnect_root_readback_expired
      [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled ]] ||
        die installed_reconnect_surviving_connector_changed
      if [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == enabled ]]; then
        reconnect_connected=yes
        printf '%s\n' 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ROOT_CONNECTED=true'
      fi
    fi
  fi
  systemctl is-active --quiet "$session_unit" || die actual_greetd_not_running
  [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
  if grep -Fqs MELANIA_QEMU_DM_SESSION_FAIL= "$base/user/native.log" "$base/user/labwc.log"; then
    die session_failed
  fi
  sleep .2
done
if [[ "$installed_withdrawal" != no ]]; then
  if [[ "$selected_survivor_shell_probe" == yes ]]; then
    [[ "$shell_probe_requested" == yes && "$shell_probe_stopped" == yes ]] ||
      die selected_survivor_shell_probe_root_trigger_not_completed
  fi
  [[ "$withdrawal_armed" == yes && "$withdrawal_disconnected" == yes ]] ||
    die installed_withdrawal_root_disconnect_not_retained
  if [[ "$installed_withdrawal" == primary || "$selected_survivor" == yes ]]; then
    [[ "$(cat /sys/class/drm/card0-Virtual-1/status)" == disconnected &&
       "$(cat /sys/class/drm/card0-Virtual-2/status)" == connected ]] ||
      die installed_primary_withdrawal_root_readback_not_retained
  elif [[ "$installed_withdrawal" == reconnect ]]; then
    [[ "$reconnect_armed" == yes && "$reconnect_connected" == yes &&
       "$(cat /sys/class/drm/card0-Virtual-2/status)" == connected ]] ||
      die installed_reconnect_root_connected_not_retained
  else
    [[ "$(cat /sys/class/drm/card0-Virtual-2/status)" == disconnected ]] ||
      die installed_withdrawal_root_disconnect_not_retained
  fi
fi
native_line="$(grep -Ex 'MELANIA_QEMU_DM_AUTHENTICATED_SESSION=native uid=[0-9]+ id=[A-Za-z0-9]+' "$base/user/native.log")"
labwc_line="$(grep -Ex 'MELANIA_QEMU_DM_AUTHENTICATED_SESSION=labwc uid=[0-9]+ id=[A-Za-z0-9]+' "$base/user/labwc.log")"
[[ "$native_line" == *" uid=$uid id="* && "$labwc_line" == *" uid=$uid id="* ]] ||
  die unexpected_login_user
native_id="${native_line##*id=}"
labwc_id="${labwc_line##*id=}"
[[ "$native_id" != "$labwc_id" ]] || die Labwc_reused_the_native_session
if [[ "$workload" == startup-refusal ]]; then
  [[ "$native_id" == "$old_id" &&
     "$(grep -Fxc "MELANIA_QEMU_DM_NATIVE_STARTUP_REFUSED=78 id=$native_id" "$base/user/native.log")" == 1 &&
     "$(cat "$base/user/render.log")" == 'NATIVE_STAGE1_BLOCKED: MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM required' ]] ||
    die installed_native_startup_refusal_not_observed
elif [[ "$workload" == runtime-incomplete ]]; then
  [[ "$native_id" == "$old_id" ]] || die wrong_retired_runtime_session
else
  grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$base/user/native.log" ||
    die installed_native_DRM_release_was_not_observed
fi
grep -Fxq 'MELANIA_QEMU_DM_LABWC_CLIENT_AND_LOGOUT=true' "$base/user/labwc.log" ||
  die authenticated_fallback_not_observed
awk -v refusal="$workload" -v prior="$native_id" -v ordinary="$ordinary_lock" '
  /^GREETER_ACTIVE stage=native pid=/ {n=NR; ncount++}
  /^PAM_WRONG_PASSWORD_REJECTED=true$/ {bad=NR; bcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=native$/ {first=NR; fcount++}
  /^GREETER_ACTIVE stage=labwc pid=/ {l=NR; lcount++}
  $0=="ROOT_TEARDOWN_WITNESSED id=" prior {gone=NR; gcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=labwc$/ {second=NR; scount++}
  /^GREETER_ACTIVE stage=done pid=/ {d=NR; dcount++}
  END {exit !(ncount==1 && bcount==1 && fcount==1 && lcount==1 && scount==1 && dcount==1 &&
              n<bad && bad<first && first<l && l<second && second<d &&
              ((refusal=="startup-refusal" || refusal=="runtime-incomplete" || refusal=="graphical-lock" || ordinary=="yes") ? (gcount==1 && l<gone && gone<second) : gcount==0))}
' "$base/greeter/trace" || die invalid_display_manager_or_PAM_order
for _ in $(seq 1 100); do
  loginctl list-sessions --no-legend > "$registry"
  if ! awk -v n="$native_id" -v l="$labwc_id" '$1==n || $1==l {found=1} END{exit !found}' "$registry"; then
    break
  fi
  sleep .2
done
! awk -v n="$native_id" -v l="$labwc_id" '$1==n || $1==l {found=1} END{exit !found}' "$registry" ||
  die logind_did_not_remove_both_sessions
printf 'MELANIA_QEMU_DM_DISTINCT_LOGIND_SESSIONS=%s %s\n' "$native_id" "$labwc_id"
if [[ "$workload" == startup-refusal ]]; then
  printf '%s\n' 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true'
elif [[ "$workload" == runtime-incomplete ]]; then
  printf '%s\n' 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true'
elif [[ "$workload" == packaged-preview ]]; then
  [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_SESSION_PASS=true' "$base/user/native.log")" == 1 ]] ||
    die installed_packaged_preview_retirement_unverified
  dpkg --purge melania-packaged-preview-fixture || die packaged_preview_fixture_purge_failed
  preview_shell_owned=0
  printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_THEN_LABWC_PASS=true'
  printf '%s\n' 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true'
elif [[ "$workload" == graphical-lock ]]; then
  [[ "$native_id" == "$old_id" && "$(cat "$second/enabled")" == disabled ]] ||
    die installed_graphical_retirement_unverified
  if [[ -f "$payload/panel-opt-in" &&
        "$(cat "$payload/panel-opt-in")" == INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_SESSION_PASS=true' "$base/user/native.log")" == 1 ]] ||
      die installed_native_shell_startup_retirement_unverified
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_THEN_LABWC_PASS=true'
  elif [[ -f "$payload/panel-opt-in" &&
          "$(cat "$payload/panel-opt-in")" == INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_SESSION_PASS=true' "$base/user/native.log")" == 1 ]] ||
      die installed_native_empty_shell_auth_retirement_unverified
    printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_THEN_LABWC_PASS=true'
  else
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_GRAPHICAL_LOCK_SESSION_PASS=true' "$base/user/native.log")" == 1 ]] ||
      die installed_graphical_retirement_unverified
    printf '%s\n' 'MELANIA_QEMU_DM_GRAPHICAL_LOCK_THEN_LABWC_PASS=true'
  fi
  printf '%s\n' 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true'
else
  printf '%s\n' 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true'
fi
