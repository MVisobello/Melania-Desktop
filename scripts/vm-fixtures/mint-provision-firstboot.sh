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
    exit 0
  fi
  sleep 2
done
false
