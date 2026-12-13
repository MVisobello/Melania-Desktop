#!/usr/bin/env bash
# Exact package and client payload; never install or launch native DRM on host.
set -euo pipefail
export LC_ALL=C
die() { printf '%s\n' "$*" >&2; exit 78; }
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] || die 'Disposable QEMU opt-in required'
login_mode="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-no}"
case "$login_mode" in
  no|YES_DISPOSABLE_QEMU) ;;
  *) die 'Invalid installed native QEMU login opt-in' ;;
esac
login_load="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD:-finite}"
case "$login_mode:$login_load" in
  *:finite|YES_DISPOSABLE_QEMU:persistent|YES_DISPOSABLE_QEMU:startup-refusal|YES_DISPOSABLE_QEMU:runtime-incomplete) ;;
  *) die 'Nondefault login workload requires the disposable display-manager probe' ;;
esac
previous="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS:-}"
previous_commit="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT:-}"
idle_arm="${MELANIA_QEMU_INSTALLED_IDLE_ARM:-}"
if [[ -n "$idle_arm" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:persistent &&
     ( "$idle_arm" == poll || "$idle_arm" == ready ) &&
     -z "$previous" && -z "$previous_commit" ]] ||
    die 'Installed idle comparison needs a single package and a persistent disposable login'
fi
pacing="${MELANIA_QEMU_INSTALLED_PACING_TRACE:-no}"
case "$pacing:$idle_arm" in
  no:*|YES_DISPOSABLE_QEMU:poll|YES_DISPOSABLE_QEMU:ready) ;;
  *) die 'Installed pacing requires an explicit persistent QEMU comparison arm' ;;
esac
if [[ -n "$previous" || -n "$previous_commit" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:persistent &&
     -n "$previous" && "$previous_commit" =~ ^[0-9a-f]{40}$ ]] ||
    die 'Native package transition requires the persistent disposable display-manager probe'
fi
lock_support="${MELANIA_QEMU_INSTALLED_LOCK_SUPPORT:-}"
if [[ -n "$lock_support" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:finite && -z "$previous" ]] ||
    die 'Lock package staging requires the finite disposable display-manager probe'
fi
[[ $# == 7 ]] || die "Usage: $0 PACKAGE.deb CLIENT CLOUD.qcow2 CLOUD_SHA256 SOURCE_SHA DEB_VERSION REPORT_DIR"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
deb="$(realpath -e "$1")"
client="$(realpath -e "$2")"
image="$(realpath -e "$3")"
image_hash="$4"
source_sha="$5"
deb_version="$6"
[[ "$image_hash" =~ ^[0-9a-f]{64}$ && "$source_sha" =~ ^[0-9a-f]{40}$ ]] || die 'Expected exact image and source hashes'
[[ -f "$deb" && -x "$client" && -f "$image" ]] || die 'Required package, client or image missing'
dpkg --validate-version "$deb_version"
[[ "$(dpkg-deb -f "$deb" Package)" == melania-native-diagnostic &&
   "$(dpkg-deb -f "$deb" Architecture)" == amd64 &&
   "$(dpkg-deb -f "$deb" Version)" == "$deb_version" ]] || die 'Wrong package'
if [[ -n "$lock_support" ]]; then
  lock_support="$(realpath -e "$lock_support")"
  [[ -f "$lock_support" &&
     "$(dpkg-deb -f "$lock_support" Package)" == melania-native-lock-support &&
     "$(dpkg-deb -f "$lock_support" Architecture)" == amd64 &&
     "$(dpkg-deb -f "$lock_support" Version)" == "$deb_version" ]] || die 'Wrong lock support package'
fi
previous_version=
if [[ -n "$previous" ]]; then
  previous="$(realpath -e "$previous")"
  [[ -f "$previous" && "$previous" != "$deb" && "$previous_commit" != "$source_sha" &&
     "$(dpkg-deb -f "$previous" Package)" == melania-native-diagnostic &&
     "$(dpkg-deb -f "$previous" Architecture)" == amd64 ]] || die 'Wrong previous diagnostic package'
  previous_version="$(dpkg-deb -f "$previous" Version)"
  dpkg --validate-version "$previous_version"
  dpkg --compare-versions "$previous_version" lt "$deb_version" || die 'Previous version must be older'
fi
[[ "$(sha256sum < "$image" | cut -d' ' -f1)" == "$image_hash" ]] || die 'Cloud image checksum mismatch'
mkdir -p "$7"
report="$(realpath -e "$7")"
[[ ! -e "$report/serial.log" ]] || die 'Use a fresh report directory'
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
qemu-img create -q -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
mkdir payload
cp "$deb" payload/candidate.deb
install -m 0555 "$client" payload/client
install -m 0444 "$root/scripts/qemu-native-diagnostic-package-guest.sh" payload/guest.sh
install -m 0444 "$root/scripts/qemu-native-package-apt.sh" payload/guest-apt.sh
printf '%s\n' "$source_sha" > payload/expected-commit
printf '%s\n' "$deb_version" > payload/expected-version
files=(candidate.deb client guest.sh guest-apt.sh expected-commit expected-version)
if [[ -n "$lock_support" ]]; then
  cp "$lock_support" payload/lock-support.deb
  files+=(lock-support.deb)
fi
if [[ -n "$previous" ]]; then
  cp "$previous" payload/previous.deb
  printf '%s\n' "$previous_commit" > payload/previous-commit
  printf '%s\n' "$previous_version" > payload/previous-version
  files+=(previous.deb previous-commit previous-version)
fi
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  install -m 0444 "$root/scripts/qemu-native-session-greeter.py" payload/login-greeter.py
  install -m 0444 "$root/scripts/qemu-native-login-guest.sh" payload/login-guest.sh
  install -m 0444 "$root/scripts/qemu-native-login-session.sh" payload/login-session.sh
  install -m 0444 "$root/scripts/qemu-native-labwc-client.sh" payload/login-labwc-client.sh
  printf '%s\n' YES_DISPOSABLE_QEMU > payload/login-opt-in
  files+=(login-greeter.py login-guest.sh login-session.sh login-labwc-client.sh login-opt-in)
  if [[ "$login_load" == persistent ]]; then
    printf '%s\n' persistent > payload/login-workload
    install -m 0444 "$root/scripts/measure-native-resources.py" payload/login-measure.py
    files+=(login-workload login-measure.py)
    if [[ -n "$idle_arm" ]]; then
      printf '%s\n' "$idle_arm" > payload/login-idle-arm
      files+=(login-idle-arm)
      if [[ "$pacing" == YES_DISPOSABLE_QEMU ]]; then
        printf '%s\n' YES_DISPOSABLE_QEMU > payload/login-pacing-trace
        files+=(login-pacing-trace)
      fi
    fi
  elif [[ "$login_load" == startup-refusal ]]; then
    printf '%s\n' startup-refusal > payload/login-workload
    files+=(login-workload)
  elif [[ "$login_load" == runtime-incomplete ]]; then
    printf '%s\n' runtime-incomplete > payload/login-workload
    install -m 0444 "$root/scripts/qemu-native-runtime-retirement.py" payload/login-runtime-witness.py
    files+=(login-workload login-runtime-witness.py)
  fi
fi
(cd payload && sha256sum "${files[@]}" > SHA256SUMS)
cp payload/SHA256SUMS "$report/payload.sha256"
printf '%s\n' "$image_hash" > "$report/cloud-image.sha256"
genisoimage -quiet -R -J -V MELANIA_PKG -o payload.iso payload
cat > meta-data <<'YAML'
instance-id: melania-diagnostic-package-vm
local-hostname: melania-package-qemu
YAML
cat > user-data <<'YAML'
#cloud-config
growpart:
  mode: auto
  devices: ["/"]
resize_rootfs: true
ssh_pwauth: false
package_update: false
package_upgrade: false
runcmd:
  - [bash, -c, 'code=0; mkdir -p /mnt/melania-native-package; mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_PKG /mnt/melania-native-package && MELANIA_QEMU_INSTALLED_NATIVE=YES_DISPOSABLE_QEMU bash /mnt/melania-native-package/guest.sh > /dev/ttyS0 2>&1 || code=$?; echo MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=$code > /dev/ttyS0; sync; poweroff -f']
YAML
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  # The packaged service stays masked; the disposable guest starts a
  # dedicated transient service with its own immutable PAM fixture command.
  awk '
    /^runcmd:$/ { print "bootcmd:"; print "  - [systemctl, mask, --runtime, greetd.service]" }
    { print }
  ' user-data > user-data.login
  mv user-data.login user-data
fi
cloud-localds seed.iso user-data meta-data
status=0
watchdog=(timeout --signal=TERM --kill-after=10s 1200s)
if [[ "$login_mode" == YES_DISPOSABLE_QEMU &&
      ( "$login_load" == startup-refusal || "$login_load" == runtime-incomplete ) ]]; then
  watchdog=(python3 "$root/scripts/watch-qemu-package-refusal.py" --serial "$report/serial.log"
    --receipt "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" --)
fi
"${watchdog[@]}" qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -display none -vga virtio -serial "file:$report/serial.log" -monitor none -no-reboot \
  -device qemu-xhci,id=melania-usb -device usb-kbd,bus=melania-usb.0 \
  -device usb-tablet,bus=melania-usb.0 -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 || status=$?
[[ -s "$report/serial.log" ]] || die 'Guest produced no serial evidence'
sed 's/\r$//' "$report/serial.log" > "$report/serial.normalized.log"
((status==0)) || die "QEMU failed with status $status; inspect serial evidence"
normalized="$report/serial.normalized.log"
proof=MELANIA_QEMU_INSTALLED_NATIVE_KMS_RETURNED=true
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  proof=MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true
  if [[ "$login_load" == startup-refusal ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact packaged startup refusal and fresh Labwc login observed'
  elif [[ "$login_load" == runtime-incomplete ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact installed runtime failure and fresh Labwc login observed'
  else
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
      die 'No authenticated native and Labwc sequence observed'
  fi
  if [[ -n "$lock_support" ]]; then
    lock_sha="$(sha256sum < "$lock_support" | cut -d' ' -f1)"
    awk -v sha="$lock_sha" '
      $0=="MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_VERIFIED=" sha {a=NR; ac++}
      $0=="MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true" {b=NR; bc++}
      $0=="MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_PURGED=true" {c=NR; cc++}
      END {exit !(ac==1 && bc==1 && cc==1 && a<b && b<c)}
    ' "$normalized" || die 'No verified optional lock package lifecycle surrounding the authenticated logins'
  else
    ! grep -Fq 'MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_' "$normalized" ||
      die 'Unexpected lock package probe in ordinary login'
  fi
  if [[ "$login_load" == persistent ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true' "$normalized")" == 1 ]] ||
      die 'No authenticated persistent workload and quiet interval observed'
    if [[ -n "$idle_arm" ]]; then
      [[ "$(grep -Fxc "MELANIA_QEMU_DM_IDLE_ARM=$idle_arm" "$normalized")" == 1 ]] ||
        die 'Installed idle comparison arm was not confirmed by the guest'
    fi
  fi
  if [[ -n "$previous" ]]; then
    awk -v old="$previous_commit $previous_version" -v new="$source_sha $deb_version" '
      $0=="MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED=" old {before=NR; b++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_UPGRADE_VERIFIED=" new {upgrade=NR; u++}
      /^MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true$/ {login=NR; l++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_DOWNGRADE_VERIFIED=" old {down=NR; d++}
      /^MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true$/ {returned=NR; r++}
      END {exit !(b==1 && u==1 && l==1 && d==1 && r==1 &&
                  before<upgrade && upgrade<login && login<down && down<returned)}
    ' "$normalized" || die 'No ordered authenticated native package upgrade and downgrade observed'
  fi
fi
for marker in "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" \
              'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true' "$proof" \
              'MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0'; do
  [[ "$(grep -Fxc "$marker" "$normalized")" == 1 ]] || die "Missing exact guest evidence: $marker"
done
! grep -Eq '^MELANIA_QEMU_(INSTALLED_NATIVE_FAIL|DM_GUEST_FAIL|DM_SESSION_FAIL)=|Kernel panic' "$normalized" || die 'Guest failure marker present'
if [[ "$pacing" == YES_DISPOSABLE_QEMU ]]; then
  python3 "$root/scripts/verify-installed-qemu-pacing.py" "$normalized" > "$report/pacing.json" ||
    die 'No verified receipt timing for the installed workload'
elif grep -q '^MELANIA_NATIVE_COPIED_ACK_TRACE' "$normalized"; then
  die 'Unexpected installed pacing trace without opt-in'
fi
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_PACKAGE_RUNTIME_PASS=true'
