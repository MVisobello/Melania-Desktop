#!/usr/bin/env bash
# Exact package and client payload; never install or launch native DRM on host.
set -euo pipefail
export LC_ALL=C
die() { printf '%s\n' "$*" >&2; exit 78; }
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] || die 'Disposable QEMU opt-in required'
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
(cd payload && sha256sum candidate.deb client guest.sh expected-commit expected-version > SHA256SUMS)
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
for marker in "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" \
              'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true' \
              'MELANIA_QEMU_INSTALLED_NATIVE_KMS_RETURNED=true' \
              'MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0'; do
  [[ "$(grep -Fxc "$marker" "$normalized")" == 1 ]] || die "Missing exact guest evidence: $marker"
done
! grep -Eq '^MELANIA_QEMU_INSTALLED_NATIVE_FAIL=|Kernel panic' "$normalized" || die 'Guest failure marker present'
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_PACKAGE_RUNTIME_PASS=true'
