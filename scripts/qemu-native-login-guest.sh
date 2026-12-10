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
forced_second=
dual_admission=no
dual_terminal=no
dual_parked=no
dual_tagged=no
private_wire=no
cleanup() {
  local code=$?
  set +e
  if [[ "$dual_tagged" == yes && "$code" != 0 ]]; then
    # If terminal authority is ambiguous, never stop the service, detach a
    # connector, delete scope, or offer Labwc as ordinary fallback. Keep its
    # original owner while the external disposable VM watchdog terminates.
    if [[ -f "$base/user/render.log" && ! -L "$base/user/render.log" ]]; then cat "$base/user/render.log"; fi
    printf '%s\n' 'MELANIA_QEMU_DM_TAGGED_EXTERNAL_DISPOSAL_REQUIRED=true'
    return "$code"
  fi
  systemctl stop "$session_unit" >/dev/null 2>&1
  [[ -z "$forced_second" ]] || printf "%s\n" detect > "$forced_second"
  if [[ "$code" != 0 ]]; then
    journalctl --no-pager -u "$session_unit" -n 100 | grep -v -E 'GREETER_SOCK|credential' || true
    loginctl list-sessions --no-legend || true
  fi
  for name in greeter/trace user/native.log user/render.log user/client.log user/labwc.log user/labwc-server.log; do
    if [[ -f "$base/$name" && ! -L "$base/$name" ]]; then cat "$base/$name"; fi
  done
  if [[ "$made_user" == 1 ]]; then userdel -r "$guest" >/dev/null 2>&1 || true; fi
  if [[ "$made_greeter" == 1 ]]; then userdel "$greeter" >/dev/null 2>&1 || true; fi
  rm -f -- "$registry"
  [[ "$base" != /run/melania-native-login || -L "$base" ]] || rm -rf -- "$base"
  [[ "$shm" != /run/melania-native-qemu || -L "$shm" ]] || rmdir "$shm" 2>/dev/null || true
}
trap cleanup EXIT
touch "$base/DISPOSABLE"
protected_profile="$payload/login-terminal-protected-pam-denial-profile"
protected_denial=no
if [[ -e "$protected_profile" || -L "$protected_profile" ]]; then
  protected_denial=yes
  for profile in login-terminal-tagged-operation-profile login-terminal-private-lock-wire-profile login-private-wire-optical-echo-profile; do
    [[ -f "$payload/$profile" && ! -L "$payload/$profile" ]] || die protected_pam_missing_optical_profile
  done
  provision="$payload/login-terminal-protected-pam-preinstall.py"
  [[ -f "$provision" && ! -L "$provision" && "$(stat -c '%u:%a' "$provision")" == 0:444 &&
     "$(findmnt -no FSTYPE,OPTIONS --target "$provision")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
    die protected_pam_untrusted_provisioner
  /usr/bin/python3 "$provision" || die protected_pam_provision_failed
fi
useradd --create-home --shell /bin/sh "$guest"
made_user=1
useradd --system --no-create-home --shell /bin/sh "$greeter"
made_greeter=1
uid="$(id -u "$guest")"
install -d -o "$guest" -g "$(id -gn "$guest")" -m 0700 "$base/user" "$base/user/empty-config" "$shm"
install -d -o "$greeter" -g "$(id -gn "$greeter")" -m 0700 "$base/greeter"
secret="$(python3 -c 'from secrets import token_hex; print(token_hex(24))')"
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
    *) die invalid_authenticated_workload ;;
  esac
fi
if [[ -e "$payload/login-dual-profile" || -L "$payload/login-dual-profile" ]]; then
  [[ "$workload" == runtime-incomplete && -f "$payload/login-dual-profile" &&
     ! -L "$payload/login-dual-profile" &&
     "$(stat -c '%u:%a' "$payload/login-dual-profile")" == 0:444 &&
     "$(cat "$payload/login-dual-profile")" == greetd-dual-admission &&
     "$(cat "$payload/login-admission-profile")" == greetd-admission ]] ||
    die invalid_separate_dual_admission_profile
  first=/sys/class/drm/card0-Virtual-1
  second=/sys/class/drm/card0-Virtual-2
  virtio_bound=0
  for link in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
    if [[ -L "$link" && "$(basename "$(readlink -f "$link")")" == virtio_gpu ]]; then virtio_bound=1; fi
  done
  [[ "$virtio_bound" == 1 && -w "$second/status" &&
     "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
    die dual_admission_requires_dormant_virtio_secondary
  if [[ -e "$payload/login-terminal-admission-profile" || -L "$payload/login-terminal-admission-profile" ]]; then
    [[ ! -e "$payload/login-dual-prepare-profile" &&
       -f "$payload/login-terminal-admission-profile" && ! -L "$payload/login-terminal-admission-profile" &&
       "$(stat -c '%u:%a:%s' "$payload/login-terminal-admission-profile")" == 0:444:26 &&
       "$(cat "$payload/login-terminal-admission-profile")" == greetd-terminal-boot-only &&
       -f "$payload/login-terminal-root-supervisor.py" && ! -L "$payload/login-terminal-root-supervisor.py" &&
       -f "$payload/login-terminal-root-witness.py" && ! -L "$payload/login-terminal-root-witness.py" ]] ||
      die invalid_separate_terminal_boot_profile
    terminal_initial_card="$(cat /sys/class/drm/card0/dev)"
    terminal_initial_primary="$(readlink -f "$first")"
    terminal_initial_modes="$(cat "$first/modes")"
    [[ -n "$terminal_initial_modes" && "$terminal_initial_card" =~ ^[0-9]+:[0-9]+$ ]] ||
      die terminal_initial_primary_not_pinned
    dual_terminal=yes
  fi
  parked_profile="$payload/login-terminal-parked-profile"
  if [[ -e "$parked_profile" || -L "$parked_profile" ]]; then
    [[ "$dual_terminal" == no && ! -e "$payload/login-dual-prepare-profile" && ! -L "$payload/login-dual-prepare-profile" &&
       -f "$parked_profile" && ! -L "$parked_profile" &&
       "$(stat -c '%u:%a:%s' "$parked_profile")" == 0:444:35 &&
       "$(cat "$parked_profile")" == greetd-terminal-parked-readonly-v1 &&
       "$(findmnt -no FSTYPE,OPTIONS --target "$parked_profile")" =~ ^iso9660[[:space:]]ro(,|$) &&
       -f "$payload/login-terminal-root-supervisor.py" &&
       -f "$payload/login-terminal-root-witness.py" ]] || die invalid_terminal_parked_profile
    terminal_initial_card="$(cat /sys/class/drm/card0/dev)"
    terminal_initial_primary="$(readlink -f "$first")"
    terminal_initial_modes="$(cat "$first/modes")"
    [[ -n "$terminal_initial_modes" && "$terminal_initial_card" =~ ^[0-9]+:[0-9]+$ ]] ||
      die terminal_initial_primary_not_pinned
    dual_terminal=yes
    dual_parked=yes
  fi
  tagged_profile="$payload/login-terminal-tagged-operation-profile"
  if [[ -e "$tagged_profile" || -L "$tagged_profile" ]]; then
    [[ "$dual_terminal" == no && ! -e "$payload/login-dual-prepare-profile" && ! -L "$payload/login-dual-prepare-profile" &&
       -f "$tagged_profile" && ! -L "$tagged_profile" &&
       "$(stat -c '%u:%a:%s' "$tagged_profile")" == 0:444:36 &&
       "$(cat "$tagged_profile")" == greetd-terminal-tagged-operation-v1 &&
       "$(findmnt -no FSTYPE,OPTIONS --target "$tagged_profile")" =~ ^iso9660[[:space:]]ro(,|$) &&
       -f "$payload/login-terminal-root-supervisor.py" &&
       -f "$payload/login-terminal-root-witness.py" ]] || die invalid_terminal_tagged_profile
    terminal_initial_card="$(cat /sys/class/drm/card0/dev)"
    terminal_initial_primary="$(readlink -f "$first")"
    terminal_initial_modes="$(cat "$first/modes")"
    [[ -n "$terminal_initial_modes" && "$terminal_initial_card" =~ ^[0-9]+:[0-9]+$ ]] ||
      die terminal_initial_primary_not_pinned
    dual_terminal=yes
    dual_tagged=yes
    wire_profile="$payload/login-terminal-private-lock-wire-profile"
    if [[ -e "$wire_profile" || -L "$wire_profile" ]]; then
      [[ -f "$wire_profile" && ! -L "$wire_profile" &&
         "$(stat -c '%u:%a:%s' "$wire_profile")" == 0:444:37 &&
         "$(cat "$wire_profile")" == greetd-terminal-private-lock-wire-v1 &&
         "$(findmnt -no FSTYPE,OPTIONS --target "$wire_profile")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
        die invalid_terminal_private_lock_wire_profile
      private_wire=yes
    fi
  fi
  forced_second="$second/status"
  printf '%s\n' on > "$forced_second"
  [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
    die dual_admission_secondary_not_dormant
  dual_admission=yes
fi
systemd-run --quiet --unit="$session_unit" --property=Type=simple   --property=KillMode=control-group --property=TimeoutStopSec=10   /usr/sbin/greetd --config "$base/greetd.toml"

publish_root_observation() {
  printf '%s\n' "$1" > "$base/.root-observation"
  chmod 0444 "$base/.root-observation"
  mv -T -- "$base/.root-observation" "$base/$2"
}

if [[ "$workload" == startup-refusal || "$workload" == runtime-incomplete ]]; then
  # Pin the old ID from logind, not from a log controlled by the session UID.
  initial_deadline=$((SECONDS+60))
  while :; do
    (( SECONDS < initial_deadline )) || die native_PAM_session_never_observed
    [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
    loginctl list-sessions --no-legend > "$registry" || die cannot_query_logind
    mapfile -t matches < <(awk -v uid="$uid" '$2==uid {print $1}' "$registry")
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
    if [[ "$dual_terminal" == yes ]]; then
      parked_option=()
      [[ "$dual_parked" == no ]] || parked_option+=(--parked-readonly)
      if [[ "$private_wire" == yes ]]; then
        echo_profile="$payload/login-private-wire-optical-echo-profile"
        if [[ -e "$echo_profile" || -L "$echo_profile" ]]; then
          if [[ "$protected_denial" == yes ]]; then
            parked_option+=(--private-lock-wire-protected-pam-denial)
          else
            parked_option+=(--private-lock-wire-optical-echo)
          fi
        else
          parked_option+=(--private-lock-wire)
        fi
      elif [[ "$dual_tagged" == yes ]]; then
        parked_option+=(--tagged-operation)
      fi
      /usr/bin/python3 "$payload/login-terminal-root-supervisor.py" "${parked_option[@]}" "$uid" "$old_id" "$cgroup" ||
        die terminal_runtime_not_independently_retired
      [[ "$private_wire" == no ]] || die wire_profile_must_never_authorize_guest_fallback
    else
      /usr/bin/python3 "$payload/login-runtime-witness.py" "$uid" "$old_id" "$cgroup" ||
        die native_runtime_not_independently_retired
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
  if [[ "$dual_admission" == yes ]]; then
    clean="MELANIA_QEMU_DM_GREETD_DUAL_NATIVE_CLEAN=true id=$old_id"
    if [[ "$dual_terminal" == yes ]]; then
      clean="MELANIA_QEMU_DM_GREETD_TERMINAL_NATIVE_CLEAN=true id=$old_id"
    fi
    [[ -f "$base/user/native.log" && ! -L "$base/user/native.log" &&
       "$(grep -Fxc "$clean" "$base/user/native.log")" == 1 &&
       "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
       "$(cat "$second/enabled")" == disabled ]] || die installed_dual_console_not_restored
    printf '%s\n' detect > "$forced_second"
    [[ "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
      die installed_dual_secondary_not_retired
    forced_second=
    if [[ "$dual_terminal" == yes ]]; then
      # Real KMS restoration is proved by the installed worker; this
      # independent root gate verifies historical connector/device and
      # mode catalogue, not a sysfs claim about exact active timings.
      [[ "$cgroup" == "/user.slice/user-$uid.slice/session-$old_id.scope" &&
         ! -e "/sys/fs/cgroup$cgroup" &&
         "$(cat /sys/class/drm/card0/dev)" == "$terminal_initial_card" &&
         "$(readlink -f "$first")" == "$terminal_initial_primary" &&
         "$(cat "$first/modes")" == "$terminal_initial_modes" &&
         "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled ]] ||
        die terminal_scope_or_outer_console_changed
      printf 'MELANIA_QEMU_DM_TERMINAL_ROOT_OUTER_CONSOLE_ONE=%s\n' "$old_id"
    fi
  elif [[ "$workload" == runtime-incomplete ]]; then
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
  systemctl is-active --quiet "$session_unit" || die actual_greetd_not_running
  [[ ! -e "$base/greeter/abort" ]] || die fixture_greeter_aborted
  if grep -Fqs MELANIA_QEMU_DM_SESSION_FAIL= "$base/user/native.log" "$base/user/labwc.log"; then
    die session_failed
  fi
  sleep .2
done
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
awk -v refusal="$workload" -v prior="$native_id" '
  /^GREETER_ACTIVE stage=native pid=/ {n=NR; ncount++}
  /^PAM_WRONG_PASSWORD_REJECTED=true$/ {bad=NR; bcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=native$/ {first=NR; fcount++}
  /^GREETER_ACTIVE stage=labwc pid=/ {l=NR; lcount++}
  $0=="ROOT_TEARDOWN_WITNESSED id=" prior {gone=NR; gcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=labwc$/ {second=NR; scount++}
  /^GREETER_ACTIVE stage=done pid=/ {d=NR; dcount++}
  END {exit !(ncount==1 && bcount==1 && fcount==1 && lcount==1 && scount==1 && dcount==1 &&
              n<bad && bad<first && first<l && l<second && second<d &&
              ((refusal=="startup-refusal" || refusal=="runtime-incomplete") ? (gcount==1 && l<gone && gone<second) : gcount==0))}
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
elif [[ "$dual_terminal" == yes ]]; then
  printf '%s\n' 'MELANIA_QEMU_DM_GREETD_TERMINAL_THEN_LABWC_PASS=true'
  if [[ "$dual_tagged" == yes ]]; then
    printf '%s\n' 'MELANIA_QEMU_DM_GREETD_TAGGED_THEN_LABWC_PASS=true'
  fi
elif [[ "$dual_admission" == yes ]]; then
  printf '%s\n' 'MELANIA_QEMU_DM_GREETD_DUAL_THEN_LABWC_PASS=true'
elif [[ "$workload" == runtime-incomplete ]]; then
  printf '%s\n' 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true'
else
  printf '%s\n' 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true'
fi
