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
  *:finite|YES_DISPOSABLE_QEMU:persistent) ;;
  *) die 'Persistent login workload requires the disposable display-manager probe' ;;
esac
readiness_profile="${MELANIA_QEMU_INSTALLED_NATIVE_READINESS:-off}"
case "$login_mode:$login_load:$readiness_profile" in
  *:off|YES_DISPOSABLE_QEMU:persistent:poll|YES_DISPOSABLE_QEMU:persistent:ready) ;;
  *) die 'Readiness calibration requires the persistent disposable display-manager probe' ;;
esac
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
printf '%s\n' "$source_sha" > payload/expected-commit
printf '%s\n' "$deb_version" > payload/expected-version
files=(candidate.deb client guest.sh expected-commit expected-version)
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
    if [[ "$readiness_profile" != off ]]; then
      printf '%s\n' "$readiness_profile" > payload/login-readiness
      files+=(login-readiness)
    fi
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
packages:
  - seatd
  - libwayland-client0
  - libegl-mesa0
  - libgl1-mesa-dri
runcmd:
  - [bash, -c, 'code=0; mkdir -p /mnt/melania-native-package; mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_PKG /mnt/melania-native-package && MELANIA_QEMU_INSTALLED_NATIVE=YES_DISPOSABLE_QEMU bash /mnt/melania-native-package/guest.sh > /dev/ttyS0 2>&1 || code=$?; echo MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=$code > /dev/ttyS0; sync; poweroff -f']
YAML
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  # The packaged service stays masked; the disposable guest starts a
  # dedicated transient service with its own immutable PAM fixture command.
  awk '
    /^packages:$/ { print "bootcmd:"; print "  - [systemctl, mask, --runtime, greetd.service]" }
    { print }
    /^  - seatd$/ {
      print "  - greetd"; print "  - labwc"; print "  - wayland-utils"; print "  - libpam-systemd"
    }
  ' user-data > user-data.login
  mv user-data.login user-data
fi
cloud-localds seed.iso user-data meta-data
status=0
timeout --signal=TERM --kill-after=10s 1200s qemu-system-x86_64 \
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
  [[ "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
    die 'No authenticated native and Labwc sequence observed'
  if [[ "$login_load" == persistent ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true' "$normalized")" == 1 ]] ||
      die 'No authenticated persistent workload and quiet interval observed'
    if [[ "$readiness_profile" != off ]]; then
      [[ "$(grep -Fxc "MELANIA_QEMU_DM_IDLE_PROFILE=${readiness_profile}" "$normalized")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_IDLE_PRESENT_COUNT_UNCHANGED=49' "$normalized")" == 1 &&
         "$(grep -Ec '^MELANIA_QEMU_DM_IDLE_BINARY_SHA256=[a-f0-9]{64}$' "$normalized")" == 1 ]] ||
        die 'No matched readiness calibration and quiet presentation window observed'
    fi
  fi
fi
for marker in "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" \
              'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true' "$proof" \
              'MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0'; do
  [[ "$(grep -Fxc "$marker" "$normalized")" == 1 ]] || die "Missing exact guest evidence: $marker"
done
! grep -Eq '^MELANIA_QEMU_(INSTALLED_NATIVE_FAIL|DM_GUEST_FAIL|DM_SESSION_FAIL)=|Kernel panic' "$normalized" || die 'Guest failure marker present'
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_PACKAGE_RUNTIME_PASS=true'
