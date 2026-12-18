#!/usr/bin/env bash
# Called only by the verified installed-package guest after archive identity checks.
set -Eeuo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
payload=/mnt/melania-native-package
base=/run/melania-native-login
guest=melania-vm-user
work="$base/user"
entry=/usr/libexec/melania-vm-acceptance/lightdm-session
config=/etc/lightdm/lightdm.conf.d/99-melania-fixture.conf
session=/usr/share/wayland-sessions
die() { printf 'MELANIA_QEMU_LIGHTDM_STOCK_FAIL=%s\n' "$*" >&2; exit 1; }
trusted() { [[ ! -L "$1" && "$(stat -c '%u:%a:%F' "$1")" == "0:$2:regular file" ]]; }
[[ "$EUID" == 0 && "${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-}" == YES_DISPOSABLE_QEMU &&
   "$(systemd-detect-virt)" =~ ^(kvm|qemu)$ ]] || exit 78
trusted "$payload/lightdm-stock-witness" 444 &&
 [[ "$(cat "$payload/lightdm-stock-witness")" == installed-lightdm-manual ]] ||
 die untrusted_fixture_selector
for part in lightdm-session login-stock-labwc-witness.sh login-labwc-client.sh \
  login-packaged-preview-session.sh packaged-preview-shell.deb melania-native-vm.desktop melania-labwc-vm.desktop lightdm-password-hash; do
  [[ "$(grep -Ec "^[a-f0-9]{64}  ${part//./[.]}$" "$payload/SHA256SUMS")" == 1 ]] || die missing_exact_payload
done
shell_archive="$payload/packaged-preview-shell.deb"
shell_package=melania-packaged-preview-fixture
shell_root=/usr/lib/melania-desktop-preview/target/debug
shell_installed=0
trusted "$shell_archive" 444 &&
 [[ "$(dpkg-deb -f "$shell_archive" Package)" == "$shell_package" &&
    "$(dpkg-deb -f "$shell_archive" Architecture)" == amd64 ]] ||
 die invalid_packaged_shell_archive
! dpkg-query -W "$shell_package" >/dev/null 2>&1 || die preexisting_packaged_shell
trusted "$payload/lightdm-session" 755 &&
 trusted "$payload/lightdm-password-hash" 444 &&
 trusted "$payload/melania-native-vm.desktop" 444 &&
 trusted "$payload/melania-labwc-vm.desktop" 444 || die unsafe_payload_permissions
! getent passwd "$guest" >/dev/null || die preexisting_test_user
for path in "$base" "$entry" "$config" "$session"/melania-{native,labwc}-vm.desktop; do
  [[ ! -e "$path" && ! -L "$path" ]] || die preexisting_stock_fixture
done
cleanup() {
  local code=$?
  set +e
  if ((code)); then
    tail -n 100 /var/log/lightdm/lightdm.log /var/log/lightdm/seat0-greeter.log 2>/dev/null || true
    for name in native.log render.log x11-window.log labwc.log labwc-server.log; do
      [[ ! -L "$work/$name" ]] && tail -n 100 "$work/$name" 2>/dev/null || true
    done
  fi
  systemctl stop lightdm >/dev/null 2>&1 || true
  rm -f -- "$entry" "$config" "$session"/melania-{native,labwc}-vm.desktop
  userdel -r "$guest" >/dev/null 2>&1 || true
  if [[ "$shell_installed" == 1 ]]; then
    dpkg --purge "$shell_package" >/dev/null 2>&1 || true
  fi
  rm -rf -- "$base"
  return "$code"
}
trap cleanup EXIT
shell_installed=1
dpkg -i "$shell_archive" || die packaged_shell_install_failed
for executable in melania-panel melania-desktop-surface; do
  trusted "$shell_root/$executable" 755 && [[ -x "$shell_root/$executable" ]] ||
    die missing_installed_packaged_shell_binary
done
printf '%s\n' 'MELANIA_QEMU_LIGHTDM_PACKAGED_SHELL_INSTALLED=true'
install -d -m 0755 "$base" "${entry%/*}" "${config%/*}" "$session"
credential=$(cat "$payload/lightdm-password-hash")
[[ "$credential" =~ ^\$6\$[A-Za-z0-9./]+\$[A-Za-z0-9./]{86}$ ]] || die invalid_disposable_password_hash
useradd -m -s /bin/bash -c 'Melania VM' -p "$credential" "$guest"
unset credential
uid="$(id -u "$guest")"
install -d -m 0700 -o "$guest" "$work" "$work/empty-config"
printf '%s\n' 'installed-lightdm-manual' >"$base/DISPOSABLE"
chmod 0444 "$base/DISPOSABLE"
install -m 0755 "$payload/lightdm-session" "$entry"
install -m 0644 "$payload/melania-native-vm.desktop" "$payload/melania-labwc-vm.desktop" "$session/"
printf '[Seat:*]\ngreeter-session=slick-greeter\n' >"$config"
chmod 0644 "$config"
! systemctl is-active --quiet lightdm || die prestarted_lightdm
if lightdm --show-config | grep -Eq '^[[:space:][:alnum:]]*autologin-user[[:space:]]*=[[:space:]]*[^[:space:]#]'; then
  die unexpected_autologin
fi
systemctl start lightdm
wait_receipt() {
  local name="$1" marker="$2" limit="$3" deadline
  deadline=$((SECONDS+limit))
  while ((SECONDS<deadline)); do
    if runuser -u "$guest" -- grep -Exm1 "$marker" "$work/$name" 2>/dev/null; then return; fi
    if runuser -u "$guest" -- grep -Eq '^MELANIA_QEMU_DM_SESSION_FAIL=' "$work/$name" 2>/dev/null; then
      die "native_or_fallback_witness_failed_$name"
    fi
    systemctl is-active --quiet lightdm || die greeter_stopped
    sleep .25
  done
  die "missing_$name"
}
wait_greeter() {
  local deadline=$((SECONDS+70))
  while ((SECONDS<deadline)); do
    if pgrep -x slick-greeter >/dev/null &&
       grep -Fq 'Loaded session /usr/share/wayland-sessions/melania-native-vm.desktop (' /var/log/lightdm/seat0-greeter.log &&
       grep -Fq 'Loaded session /usr/share/wayland-sessions/melania-labwc-vm.desktop (' /var/log/lightdm/seat0-greeter.log; then return; fi
    sleep .25
  done
  die missing_stock_session_candidates
}
wait_greeter
printf '%s\n' 'MELANIA_QEMU_LIGHTDM_NATIVE_USER_SELECTION_REQUIRED=true'
receipt="$(wait_receipt native.log "MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=native uid=$uid id=[A-Za-z0-9]+ vt=[1-9][0-9]*" 140)"
previous="${receipt#* id=}"; previous="${previous%% *}"
printf '%s\n' "$receipt"
wait_receipt native.log 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' 120
deadline=$((SECONDS+60))
while loginctl show-session "$previous" -p Id --value >/dev/null 2>&1; do
  ((SECONDS<deadline)) || die native_lightdm_session_not_retired
  sleep .25
done
printf '%s\n' "$previous" >"$base/native-session-retired"
chmod 0444 "$base/native-session-retired"
wait_greeter
printf '%s\n' 'MELANIA_QEMU_LIGHTDM_LABWC_USER_SELECTION_REQUIRED=true'
receipt="$(wait_receipt labwc.log "MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=labwc uid=$uid id=[A-Za-z0-9]+ vt=[1-9][0-9]*" 140)"
current="${receipt#* id=}"; current="${current%% *}"
[[ "$current" != "$previous" ]] || die reused_native_session_for_fallback
printf '%s\n' "$receipt"
wait_receipt labwc.log 'MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true' 75
deadline=$((SECONDS+60))
while loginctl show-session "$current" -p Id --value >/dev/null 2>&1; do
  ((SECONDS<deadline)) || die fallback_lightdm_session_not_retired
  sleep .25
done
dpkg --purge "$shell_package" || die packaged_shell_purge_failed
shell_installed=0
[[ ! -e "$shell_root/melania-panel" && ! -e "$shell_root/melania-desktop-surface" ]] ||
  die packaged_shell_left_binaries
# Emit the bounded detailed runtime receipts before destroying the VM account.
for name in native.log render.log labwc.log wayland-info; do
  [[ ! -L "$work/$name" ]] && runuser -u "$guest" -- tail -n 100 "$work/$name"
done
printf '%s\n' 'MELANIA_QEMU_LIGHTDM_TWO_FRESH_SESSIONS_RETIRED=true'
