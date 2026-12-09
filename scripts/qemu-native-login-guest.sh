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
systemd-run --quiet --unit="$session_unit" --property=Type=simple   --property=KillMode=control-group --property=TimeoutStopSec=10   /usr/sbin/greetd --config "$base/greetd.toml"
workload=finite
if [[ -f "$payload/login-workload" ]]; then
  [[ "$(cat "$payload/login-workload")" == persistent && -f "$payload/login-measure.py" ]] ||
    die invalid_authenticated_workload
  workload=persistent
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
grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$base/user/native.log" ||
  die installed_native_DRM_release_was_not_observed
grep -Fxq 'MELANIA_QEMU_DM_LABWC_CLIENT_AND_LOGOUT=true' "$base/user/labwc.log" ||
  die authenticated_fallback_not_observed
awk '
  /^GREETER_ACTIVE stage=native pid=/ {n=NR; ncount++}
  /^PAM_WRONG_PASSWORD_REJECTED=true$/ {bad=NR; bcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=native$/ {first=NR; fcount++}
  /^GREETER_ACTIVE stage=labwc pid=/ {l=NR; lcount++}
  /^PAM_CORRECT_PASSWORD_ACCEPTED stage=labwc$/ {second=NR; scount++}
  /^GREETER_ACTIVE stage=done pid=/ {d=NR; dcount++}
  END {exit !(ncount==1 && bcount==1 && fcount==1 && lcount==1 && scount==1 && dcount==1 &&
              n<bad && bad<first && first<l && l<second && second<d)}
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
printf '%s\n' 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true'
