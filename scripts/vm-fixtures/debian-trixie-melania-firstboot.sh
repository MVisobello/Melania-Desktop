#!/usr/bin/env bash
# Executed only in the overlay of the named disposable Debian 13 guest.
set -Eeuo pipefail
export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive
[[ "$(systemd-detect-virt --vm)" =~ ^(kvm|qemu)$ && "$(cat /etc/hostname)" = debianqatest ]]
grep -qx 'ID=debian' /etc/os-release
grep -qx 'VERSION_CODENAME=trixie' /etc/os-release
[[ "$(dpkg --print-architecture)" = amd64 ]]
[[ "$(readlink -f /etc/systemd/system/display-manager.service)" = */lightdm.service ]]
getent passwd debianqa >/dev/null
stty -F /dev/ttyS0 -opost
receipt() { printf '%s\n' "$*" > /dev/ttyS0; }
phase=mount
trap 'receipt "TRIXIE_QA_STAGE_FAILED=$phase"' ERR
exec >/var/log/melania-trixie-qa.log 2>&1
phase=enroll_disposable_qa_user
seed=/root/.melania-trixie-qa-enrollment
if [[ -e "$seed" ]]; then
  set +x
  [[ ! -L "$seed" && -f "$seed" && "$(stat -c '%u:%a' "$seed")" == 0:600 ]]
  [[ "$(wc -l < "$seed")" == 1 ]]
  grep -Eq '^debianqa:\$6\$[./a-zA-Z0-9]+\$[./a-zA-Z0-9]+$' "$seed"
  if ! chpasswd --encrypted < "$seed" >/dev/null 2>&1; then
    rm -f -- "$seed"
    exit 78
  fi
  IFS=: read -r qa_user qa_value < "$seed"
  rm -f -- "$seed"
  test "$qa_user" = debianqa
  (
    while IFS=: read -r account shadow rest; do
      if [[ "$account" == debianqa ]]; then [[ "$shadow" == "$qa_value" ]]; exit; fi
    done < /etc/shadow
    exit 1
  )
  unset qa_value qa_user
  receipt MELANIA_TRIXIE_DISPOSABLE_QA_USER_ENROLLED=true
fi
phase=mount
disc=/dev/disk/by-label/MELANIA_MINT_QA
for i in $(seq 1 50); do [[ -b "$disc" ]] && break; sleep 2; done
test -b "$disc"
[[ "$(lsblk --noheadings --nodeps -o TYPE "$disc" | xargs)" = rom ]]
m=/mnt/melania-trixie-qa-verified
install -d -m 0755 "$m"
mount -t iso9660 -o ro,nosuid,nodev,noexec "$disc" "$m"
phase=verify_media
(cd "$m" && sha256sum --strict -c MEDIA-MANIFEST)
test "$(cat "$m/SOURCE-COMMIT")" = a9473b09e2d1c9092114c7bb60cd0c5c83a1e927
test "$(cat "$m/NATIVE-SOURCE-COMMIT")" = 5440221eb31e374cdcc7c78bd9f1b0112416c862
(
  cd "$m"
  cat <<'DIGESTS' | sha256sum -c
e7c94cae9bb26a183ae335193e7b2f68d0006c1a2c96aa518234487912548a14  native.deb
4ed0752a1127d2ec73666a8e8523bdad139ffc4a7f1808c8a4dcbac333839818  fallback.deb
DIGESTS
)
snapshot() {
  find /etc/lightdm /etc/pam.d -type f -print0 | sort -z | xargs -0 sha256sum
  readlink -f /etc/systemd/system/display-manager.service
}
before="$(snapshot)"
phase=install_signed_packages
opts=(-o Acquire::AllowInsecureRepositories=false -o Acquire::AllowDowngradeToInsecureRepositories=false -o APT::Get::AllowUnauthenticated=false)
apt-get "${opts[@]}" update
apt-get "${opts[@]}" -s --no-install-recommends --no-remove install "$m/native.deb" "$m/fallback.deb" xauth xterm x11-utils wayland-utils > /run/melania-apt.plan
if grep -Eq '^Remv\s|^Purg\s' /run/melania-apt.plan; then exit 65; fi
apt-get "${opts[@]}" -y --no-install-recommends --no-remove install "$m/native.deb" "$m/fallback.deb" xauth xterm x11-utils wayland-utils
for package in melania-native-diagnostic melania-desktop-preview; do
  test "$(dpkg-query -W -f='${db:Status-Status}' "$package")" = installed
  expected=a9473b09e2d1c9092114c7bb60cd0c5c83a1e927
  if [[ "$package" = melania-native-diagnostic ]]; then expected=5440221eb31e374cdcc7c78bd9f1b0112416c862; fi
  test "$(cat "/usr/lib/$package/COMMIT")" = "$expected"
done
# Ensure original authentication/UI config is unmodified. Additional owned
# PAM entries shipped by the candidate must not replace any stock paths.
while read -r signature path; do
  [[ "$signature" =~ ^[0-9a-f]{64}$ ]] || continue
  test "$(sha256sum -- "$path" | cut -d' ' -f1)" = "$signature"
done <<< "$before"
[[ "$(readlink -f /etc/systemd/system/display-manager.service)" = */lightdm.service ]]
receipt MELANIA_TRIXIE_DISK_GUEST_PACKAGES_INSTALLED=true
phase=register_test_entries
input="$m/witnesses"
(cd "$input" && sha256sum --strict -c SHA256SUMS)
base=/run/melania-native-login
payload=/mnt/melania-native-package
entry=/usr/libexec/melania-vm-acceptance/lightdm-session
sessions=/usr/share/wayland-sessions
for path in "$base" "$payload" "$entry" "$sessions/melania-native-vm.desktop" "$sessions/melania-labwc-vm.desktop"; do
  [[ ! -e "$path" && ! -L "$path" ]]
done
install -d -m 0755 "$base" "$payload" "${entry%/*}" "$sessions"
install -d -o debianqa -m 0700 "$base/user" "$base/user/empty-config"
printf '%s\n' installed-lightdm-manual > "$base/DISPOSABLE"
chmod 0444 "$base/DISPOSABLE"
for name in lightdm-stock-witness login-workload packaged-preview-outputs; do
  install -m 0444 "$input/$name" "$payload/$name"
done
for name in login-stock-labwc-witness.sh login-labwc-client.sh login-packaged-preview-session.sh; do
  sed 's/\bmintqa\b/debianqa/g' "$input/$name" > "$payload/$name"
  chmod 0755 "$payload/$name"
done
# On authenticated VM start, preserve the exit code of the unmodified binary.
# Patch only the exact root-owned copy made above from the verified media.
witness="$payload/login-packaged-preview-session.sh"
anchor='  kill -0 "$child" || fail installed_packaged_compositor_exited'
phase=install_native_exit_diagnostic
[[ -f "$witness" && ! -L "$witness" && "$(stat -c '%u:%a' "$witness")" = 0:755 ]]
cmp -s "$witness" <(sed 's/\bmintqa\b/debianqa/g' "$input/login-packaged-preview-session.sh")
[[ "$(grep -Fxc "$anchor" "$witness")" = 1 ]]
sed -i '/^  kill -0 "\$child" || fail installed_packaged_compositor_exited$/c\
  if ! kill -0 "$child"; then\
    child_status=0\
    wait "$child" || child_status=$?\
    printf "MELANIA_VM_NATIVE_CHILD_STATUS=%d\\n" "$child_status" >> "$work/render.log"\
    child=\
    fail installed_packaged_compositor_exited\
  fi' "$witness"
bash -n "$witness"
grep -Fq 'MELANIA_VM_NATIVE_CHILD_STATUS=%d' "$witness"
receipt MELANIA_TRIXIE_NATIVE_EXIT_DIAGNOSTIC_READY=true
sed 's/\bmintqa\b/debianqa/g' "$input/lightdm-session" > "$entry"
chmod 0755 "$entry"
for name in melania-native-vm.desktop melania-labwc-vm.desktop; do
  install -m 0644 "$input/$name" "$sessions/$name"
done
receipt MELANIA_TRIXIE_DISK_GUEST_TEST_ENTRIES_REGISTERED=true
phase=greeter_safety_guard
while read -r sid _; do
  [[ "$sid" =~ ^[A-Za-z0-9]+$ ]] || continue
  test "$(loginctl show-session "$sid" -p Class --value)" != user
done < <(loginctl list-sessions --no-legend --no-pager)
phase=greeter_restart
systemctl restart lightdm.service
phase=greeter_ready
for i in $(seq 1 70); do
  while read -r sid _; do
    [[ "$sid" =~ ^[A-Za-z0-9]+$ ]] || continue
    [[ "$(loginctl show-session "$sid" -p Class --value)" = greeter ]] || continue
    [[ "$(loginctl show-session "$sid" -p Seat --value)" = seat0 ]] || continue
    [[ "$(loginctl show-session "$sid" -p Active --value)" = yes ]] || continue
    systemctl is-active --quiet lightdm.service
    receipt MELANIA_TRIXIE_DISK_GUEST_ENTRIES_READY=true
    ready=1
    break 2
  done < <(loginctl list-sessions --no-legend --no-pager)
  sleep 2
done
test "${ready:-0}" = 1

phase=native_login_and_first_frames
seen() {
  runuser -u debianqa -- grep -Eq -- "$2" "$base/user/$1" 2>/dev/null
}
# End with an explicit guest-side phase before the host's watchdog.
# Emit only fixed state labels, never account names or greeter logs.
for i in $(seq 1 90); do
  if (( i == 5 || i == 15 || i == 35 )); then
    login_state=none
    while read -r sid _; do
      [[ "$sid" =~ ^[A-Za-z0-9]+$ ]] || continue
      [[ "$(loginctl show-session "$sid" -p Seat --value)" = seat0 ]] || continue
      [[ "$(loginctl show-session "$sid" -p Active --value)" = yes ]] || continue
      case "$(loginctl show-session "$sid" -p Class --value):$(loginctl show-session "$sid" -p Type --value)" in
        user:wayland) login_state=wayland ;;
        user:x11) login_state=x11 ;;
        greeter:*) login_state=greeter ;;
        *) login_state=other ;;
      esac
      break
    done < <(loginctl list-sessions --no-legend --no-pager)
    receipt "MELANIA_TRIXIE_NATIVE_LOGIN_STATE_${i}=${login_state}"
  fi
  if [[ "${authenticated:-0}" = 0 ]] && seen native.log '^MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=native uid=[0-9]+ id=[A-Za-z0-9]+ vt=[1-9][0-9]*$'; then
    authenticated=1
    receipt MELANIA_TRIXIE_NATIVE_PAM_AND_VT_VALIDATED=true
  fi
  if [[ "${desktop:-0}" = 0 ]] && seen render.log '^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true width=[1-9][0-9]* height=[1-9][0-9]*$'; then
    desktop=1
    receipt MELANIA_TRIXIE_NATIVE_DESKTOP_FIRST_FRAME=true
  fi
  if [[ "${authenticated:-0}" = 1 && "${desktop:-0}" = 1 ]] &&
     seen render.log '^MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$'; then
    receipt MELANIA_TRIXIE_NATIVE_GRAPHICS_AND_XWAYLAND=true
    native_graphics=1
    break
  fi
  if seen native.log '^MELANIA_QEMU_DM_SESSION_FAIL=[a-zA-Z0-9_]+$'; then
    for reason in installed_packaged_compositor_exited packaged_panel_first_scanout_timeout \
      packaged_desktop_first_scanout_timeout missing_real_packaged_preview_binaries; do
      if seen native.log "^MELANIA_QEMU_DM_SESSION_FAIL=$reason$"; then
        receipt "MELANIA_TRIXIE_NATIVE_FAILURE_REASON=$reason"
        break
      fi
    done
    child_status="$(runuser -u debianqa -- sed -nE 's/^MELANIA_VM_NATIVE_CHILD_STATUS=([0-9]{1,3})$/\1/p' "$base/user/render.log" 2>/dev/null | tail -n 1)" || child_status=
    if [[ "$child_status" =~ ^[0-9]{1,3}$ ]] && (( 10#$child_status <= 255 )); then
      receipt "MELANIA_TRIXIE_NATIVE_CHILD_EXIT_STATUS=$child_status"
    fi
    phase=native_witness_exited
    false
  fi
  sleep 2
done
read_witness_session() {
  local mode="$1" line expected guest_uid
  guest_uid="$(id -u debianqa)"
  expected="^MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=$mode uid=$guest_uid id=([A-Za-z0-9]+) vt=[1-9][0-9]*$"
  local -a records
  mapfile -t records < <(runuser -u debianqa -- grep -Ex -- "$expected" "$base/user/$mode.log" 2>/dev/null || true)
  [[ "${#records[@]}" == 1 && "${records[0]}" =~ $expected ]] || return 1
  printf '%s\n' "${BASH_REMATCH[1]}"
}
if [[ "${native_graphics:-0}" = 1 ]]; then
  phase=native_clean_retirement
  prior="$(read_witness_session native)"
  retired=0
  for i in $(seq 1 80); do
    if seen native.log '^MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true$' &&
       ! loginctl show-session "$prior" -p Id --value >/dev/null 2>&1 &&
       systemctl is-active --quiet lightdm.service; then
      (
        set -o noclobber
        printf '%s\n' "$prior" > "$base/native-session-retired"
      )
      chmod 0444 "$base/native-session-retired"
      receipt MELANIA_TRIXIE_NATIVE_CLEAN_RETIREMENT=true
      retired=1
      break
    fi
    sleep 2
  done
  [[ "$retired" = 1 ]]
  phase=fresh_labwc_login_and_retirement
  for i in $(seq 1 100); do
    if seen labwc.log '^MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true$'; then
      fresh="$(read_witness_session labwc)"
      [[ "$fresh" != "$prior" ]]
      if ! loginctl show-session "$fresh" -p Id --value >/dev/null 2>&1 &&
         systemctl is-active --quiet lightdm.service; then
        receipt MELANIA_TRIXIE_LABWC_FRESH_CLIENT_AND_RETIREMENT=true
        receipt MELANIA_TRIXIE_NATIVE_AND_FALLBACK_PASSED=true
        exit 0
      fi
    fi
    if seen labwc.log '^MELANIA_QEMU_DM_SESSION_FAIL=[a-zA-Z0-9_]+$'; then
      receipt MELANIA_TRIXIE_LABWC_WITNESS_FAILED=true
      false
    fi
    sleep 2
  done
  false
fi
if [[ "${authenticated:-0}" = 0 ]]; then
  # Emit fixed classifications only. Do not export the raw journal.
  if journalctl -b --no-pager -t lightdm -o cat | grep -E 'pam_unix\(lightdm:auth\): authentication failure' >/dev/null; then
    receipt MELANIA_TRIXIE_LIGHTDM_AUTH_FAILURE_OBSERVED=true
  fi
  if journalctl -b --no-pager -t lightdm -o cat | grep -E 'pam_unix\(lightdm:session\): session opened for user debianqa([[:space:]]|$)' >/dev/null; then
    receipt MELANIA_TRIXIE_LIGHTDM_PAM_SESSION_OPENED=true
  fi
  phase=native_pam_and_vt_not_observed
elif [[ "${desktop:-0}" = 0 ]]; then
  phase=native_first_frame_not_observed
else
  phase=native_x11_scanout_not_observed
fi
false
