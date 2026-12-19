#!/usr/bin/env bash
# Executed only in the overlay of the named disposable Mint guest.
set -Eeuo pipefail
export LC_ALL=C
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
[[ "$(systemd-detect-virt --vm)" =~ ^(qemu|kvm)$ && "$(cat /etc/hostname)" = minttest ]] || exit 64
grep -qx 'ID=linuxmint' /etc/os-release
grep -Eq '^VERSION_ID="?22\.3"?$' /etc/os-release
[[ -c /dev/ttyS0 ]] || exit 64
stty -F /dev/ttyS0 -opost
receipt() { printf '%s\n' "$*" > /dev/ttyS0; }
log=/var/log/melania-qa-provision.log
trap 'rc=$?; receipt MINT_QA_FIRSTBOOT_FAILED; receipt "MINT_QA_PHASE=${phase:-initial} STATUS=$rc"' ERR
exec >"$log" 2>&1
phase=wait_media
disc=/dev/disk/by-label/MELANIA_MINT_QA
for i in $(seq 1 60); do [[ -b "$disc" ]] && break; sleep 2; done
test -b "$disc"
[[ "$(lsblk --noheadings --nodeps -o TYPE "$disc" | xargs)" = rom ]]
m=/mnt/melania-mint-qa-verified
install -d -m 0755 "$m"
mount -t iso9660 -o ro,nosuid,nodev,noexec "$disc" "$m"
phase=verify_media
(cd "$m" && sha256sum --strict -c MEDIA-MANIFEST)
phase=install_signed_dependencies
receipt MINT_QA_SIGNED_PACKAGE_STAGE_STARTED
# Running bash explicitly permits mounted scripts without enabling executables on media.
timeout --kill-after=20s 900 bash "$m/witnesses/stage-mint-validation-inputs.sh" --install "$m"
grep -Fxq 'MELANIA_MINT_PINNED_PACKAGES_INSTALLED_WITH_DEFAULT_UNCHANGED=true' "$log"
receipt MELANIA_MINT_PINNED_PACKAGES_INSTALLED_WITH_DEFAULT_UNCHANGED=true
phase=register_test_entries
bash "$m/witnesses/stock-mint-lightdm-sessions.sh" setup "$m/witnesses"
grep -Fxq 'MINT_LIGHTDM_TEST_ENTRIES_READY_NO_DEFAULT_CHANGE=true' "$log"
receipt MINT_LIGHTDM_TEST_ENTRIES_READY_NO_DEFAULT_CHANGE=true
# At most a greeter is active; a real user's session would prohibit a restart.
for sid in $(loginctl list-sessions --no-legend --no-pager | awk '{print $1}'); do
  test "$(loginctl show-session "$sid" -p Class --value)" != user
done
phase=refresh_unused_greeter
systemctl restart lightdm.service
for i in $(seq 1 75); do
  if pgrep -x slick-greeter >/dev/null && systemctl is-active --quiet lightdm.service; then
    receipt MINT_QA_FIRSTBOOT_COMPLETE
    break
  fi
  sleep 2
done
pgrep -x slick-greeter >/dev/null
systemctl is-active --quiet lightdm.service

# The witness runs as the normal session user. The root observer only
# checks receipts and whether logind has retired each session.
user=mintqa
witness="$m/witnesses/stock-mint-lightdm-sessions.sh"
seen() {
  runuser -u "$user" -- grep -Fxq -- "$2" "/run/melania-native-login/user/$1.log" 2>/dev/null
}
observe() {
  local mode="$1" marker="$2" action="$3" complete="$4" i
  for ((i=0;i<230;i++)); do
    if seen "$mode" "$marker" && bash "$witness" "$action"; then
      receipt "$complete"
      return 0
    fi
    sleep 2
  done
  return 1
}
phase=native_login_and_retirement
observe native MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true retire-native MINT_LIGHTDM_NATIVE_SESSION_RETIRED=true
phase=labwc_login_and_retirement
observe labwc MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true finish MINT_LIGHTDM_TWO_MANUAL_SESSIONS_RETIRED=true
phase=cleanup
bash "$witness" cleanup
receipt MINT_LIGHTDM_TEST_ENTRIES_REMOVED=true
