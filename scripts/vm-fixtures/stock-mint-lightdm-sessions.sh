#!/usr/bin/env bash
# Test-only LightDM entries. Does not alter the system default or restart LightDM.
set -Eeuo pipefail
export LC_ALL=C
guest=mintqa
source_rev=a9473b09e2d1c9092114c7bb60cd0c5c83a1e927
witness_rev=81eb1e6d49977774546f21e04d7f3c300486c098
base=/run/melania-native-login
payload=/mnt/melania-native-package
entry=/usr/libexec/melania-vm-acceptance/lightdm-session
sessions=/usr/share/wayland-sessions
work="$base/user"
fail() { printf 'MINT_LIGHTDM_TEST_FAIL=%s\n' "$*" >&2; exit 64; }
(( $# >= 1 )) || fail missing_mode
case "$1" in setup|retire-native|finish|cleanup) ;; *) fail invalid_mode;; esac
[[ "$EUID" = 0 && "$(systemd-detect-virt --vm)" =~ ^(kvm|qemu)$ ]] || fail outside_disposable_qemu
[[ "$(cat /etc/hostname)" = minttest ]] || fail unexpected_guest_hostname
grep -qx 'ID=linuxmint' /etc/os-release && grep -Eq '^VERSION_ID="?22\.3"?$' /etc/os-release || fail unexpected_guest_release
[[ "$(readlink -f /etc/systemd/system/display-manager.service)" = */lightdm.service ]] || fail unexpected_display_manager
getent passwd "$guest" >/dev/null || fail absent_disposable_account
uid="$(id -u "$guest")"
[[ "$uid" -ge 1000 && "$uid" -lt 60000 ]] || fail unexpected_disposable_uid
safe() { [[ -f "$1" && ! -L "$1" && "$(stat -c '%u:%a' "$1")" = "0:$2" ]]; }
session_entries=(melania-native-vm.desktop melania-labwc-vm.desktop)
payload_files=(lightdm-stock-witness login-workload packaged-preview-outputs login-stock-labwc-witness.sh login-labwc-client.sh login-packaged-preview-session.sh)
for package in melania-native-diagnostic melania-desktop-preview; do
  [[ "$(dpkg-query -W -f='${db:Status-Status}' "$package")" = installed &&
     "$(cat "/usr/lib/$package/COMMIT")" = "$source_rev" ]] || fail incorrect_installed_packages
done
read_login_id() {
  local mode="$1" file expected
  file="$work/$mode.log"
  [[ -f "$file" && ! -L "$file" ]] || fail missing_session_receipt
  expected="^MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=$mode uid=$uid id=([A-Za-z0-9]+) vt=[1-9][0-9]*$"
  local -a records
  mapfile -t records < <(runuser -u "$guest" -- grep -Ex "$expected" "$file")
  [[ "${#records[@]}" = 1 && "${records[0]}" =~ $expected ]] || fail ambiguous_session_receipt
  printf '%s\n' "${BASH_REMATCH[1]}"
}
retired() {
  if loginctl show-session "$1" -p Id --value >/dev/null 2>&1; then fail still_active; fi
}
case "$1" in
  setup)
    [[ $# = 2 ]] || fail missing_witness_directory
    input="$(realpath -e -- "$2")"
    [[ "$(findmnt -rn -o FSTYPE --target "$input")" = iso9660 &&
       ",$(findmnt -rn -o OPTIONS --target "$input")," = *,ro,* ]] || fail witness_input_not_readonly_iso
    [[ -d "$input" && "$(cat "$input/SOURCE-COMMIT")" = "$witness_rev" ]] || fail unexpected_witness_source
    (cd "$input" && sha256sum --strict -c SHA256SUMS) || fail witness_digest_mismatch
    for name in "${payload_files[@]}" "${session_entries[@]}" lightdm-session; do
      [[ -f "$input/$name" && ! -L "$input/$name" ]] || fail missing_witness_input
      [[ "$(grep -cE "^[a-f0-9]{64}  ${name//./[.]}$" "$input/SHA256SUMS")" = 1 ]] || fail unsealed_witness_input
    done
    manager_config="$(lightdm --show-config)"
    if grep -Eq '^[[:space:][:alnum:]]*autologin-user[[:space:]]*=[[:space:]]*[^[:space:]#]' <<< "$manager_config"; then fail unexpected_autologin; fi
    for path in "$base" "$payload" "$entry" "$sessions/${session_entries[0]}" "$sessions/${session_entries[1]}"; do
      [[ ! -e "$path" && ! -L "$path" ]] || fail preexisting_fixture
    done
    install -d -m 0755 "$base" "$payload" "$sessions" "${entry%/*}"
    install -d -m 0700 -o "$guest" "$work" "$work/empty-config"
    printf '%s\n' installed-lightdm-manual > "$base/DISPOSABLE"
    chmod 0444 "$base/DISPOSABLE"
    for name in "${payload_files[@]}"; do
      case "$name" in *.sh) perm=0755;; *) perm=0444;; esac
      install -m "$perm" "$input/$name" "$payload/$name"
    done
    install -m 0755 "$input/lightdm-session" "$entry"
    for name in "${session_entries[@]}"; do install -m 0644 "$input/$name" "$sessions/$name"; done
    printf '%s\n' MINT_LIGHTDM_TEST_ENTRIES_READY_NO_DEFAULT_CHANGE=true
    ;;
  retire-native)
    [[ $# = 1 ]] || fail unexpected_argument
    safe "$base/DISPOSABLE" 444 && [[ ! -e "$base/native-session-retired" && ! -L "$base/native-session-retired" ]] || fail invalid_fixture_state
    previous="$(read_login_id native)"
    runuser -u "$guest" -- grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$work/native.log" || fail missing_native_ack_and_release
    retired "$previous"
    printf '%s\n' "$previous" > "$base/native-session-retired"
    chmod 0444 "$base/native-session-retired"
    printf '%s\n' MINT_LIGHTDM_NATIVE_SESSION_RETIRED=true
    ;;
  finish)
    [[ $# = 1 ]] || fail unexpected_argument
    safe "$base/DISPOSABLE" 444 && safe "$base/native-session-retired" 444 || fail invalid_fixture_state
    previous="$(cat "$base/native-session-retired")"
    new="$(read_login_id labwc)"
    [[ "$previous" =~ ^[A-Za-z0-9]+$ && "$new" != "$previous" ]] || fail same_session
    runuser -u "$guest" -- grep -Fxq 'MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true' "$work/labwc.log" || fail no_fallback_client
    retired "$previous"; retired "$new"
    printf '%s\n' MINT_LIGHTDM_TWO_MANUAL_SESSIONS_RETIRED=true
    ;;
  cleanup)
    [[ $# = 1 ]] || fail unexpected_argument
    safe "$base/DISPOSABLE" 444 && [[ "$(cat "$base/DISPOSABLE")" = installed-lightdm-manual ]] || fail invalid_fixture_state
    rm -f -- "$sessions/${session_entries[0]}" "$sessions/${session_entries[1]}" "$entry"
    rm -rf -- "$base" "$payload"
    printf '%s\n' MINT_LIGHTDM_TEST_ENTRIES_REMOVED=true
    ;;
esac
