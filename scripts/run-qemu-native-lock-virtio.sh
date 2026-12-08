#!/usr/bin/env bash
# Minimal, disposable Ubuntu guest for the named private virtio echo FD.
# The workflow builds a test binary; no desktop, unlock, PAM, or real DRM.
set -euo pipefail
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU && $# == 2 ]] || exit 78
guest="$(realpath "$1")"
report="$(realpath "$2")"
root="$(cd "$(dirname "$0")" && pwd)"
[[ -x "$guest" && -d "$report" && ! -e "$report/serial.log" && ! -e "$report/host.log" ]] || exit 78
work="$(mktemp -d)"
vm=''
trap '[[ -z "$vm" ]] || { kill -TERM "$vm" 2>/dev/null || true; wait "$vm" 2>/dev/null || true; }; rm -rf "$work"' EXIT
cd "$work"
base=https://cloud-images.ubuntu.com/noble/current
name=noble-server-cloudimg-amd64.img
curl -fsSL --retry 2 --connect-timeout 20 --max-time 240 "$base/$name" -o base.qcow2
curl -fsSL --retry 2 --connect-timeout 20 --max-time 60 "$base/SHA256SUMS" -o SHA256SUMS
digest="$(awk -v name="$name" '$2==name || $2=="*"name {print $1}' SHA256SUMS)"
[[ "$digest" =~ ^[0-9a-f]{64}$ ]] || exit 1
printf '%s  base.qcow2\n' "$digest" | sha256sum --strict -c -
printf '%s  %s/%s\n' "$digest" "$base" "$name" > "$report/image.digest"
qemu-img create -q -f qcow2 -F qcow2 -b "$work/base.qcow2" guest.qcow2
install -m 0555 "$guest" lock-virtio
cat > guest.sh <<'GUEST'
#!/bin/bash
set -euo pipefail
exec > /dev/ttyS0 2>&1
code=1
trap 'if [[ "$code" != 0 ]]; then echo "MELANIA_LOCK_VIRTIO_FAIL=fixture_exit_$code"; fi; systemctl --no-block poweroff' EXIT
modprobe virtio_console
for _ in $(seq 1 50); do
  [[ ! -c /dev/virtio-ports/org.melania.qemu.ordinary-lock-proof ]] || break
  sleep .1
done
[[ -c /dev/virtio-ports/org.melania.qemu.ordinary-lock-proof ]]
export MELANIA_NATIVE_QEMU_ORDINARY_LOCK=YES_DISPOSABLE_QEMU
timeout --signal=TERM --kill-after=2s 55s /mnt/lock-proof/lock-virtio
code=0
GUEST
genisoimage -quiet -r -V MELANIALOCK -o probe.iso lock-virtio guest.sh
cat > user-data <<'SEED'
#cloud-config
package_update: false
package_upgrade: false
bootcmd:
  - [mkdir, -p, /mnt/lock-proof]
  - [mount, -o, ro, /dev/disk/by-label/MELANIALOCK, /mnt/lock-proof]
  - [bash, /mnt/lock-proof/guest.sh]
SEED
printf '%s\n' 'instance-id: melania-lock-virtio-qemu' 'local-hostname: lock-virtio-qemu' > meta-data
cat > network-config <<'NET'
version: 2
ethernets:
  proofnic:
    match:
      macaddress: "52:54:00:12:34:56"
    dhcp4: true
    optional: true
NET
cloud-localds --network-config=network-config seed.iso user-data meta-data
cp /usr/share/OVMF/OVMF_VARS_4M.fd vars.fd
: > "$report/serial.log"
timeout --signal=TERM --kill-after=5s 330s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 1536 -display none \
  -netdev user,id=bootdhcp,restrict=on -device virtio-net-pci,netdev=bootdhcp,mac=52:54:00:12:34:56 \
  -monitor none -no-reboot -serial "file:$report/serial.log" \
  -drive if=pflash,unit=0,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
  -drive "if=pflash,unit=1,format=raw,file=$work/vars.fd" \
  -device virtio-scsi-pci,id=scsi \
  -drive "if=none,file=$work/guest.qcow2,id=disk,format=qcow2" -device scsi-hd,drive=disk \
  -drive "if=none,file=$work/seed.iso,id=seed,format=raw,media=cdrom,readonly=on" -device scsi-cd,drive=seed \
  -drive "if=none,file=$work/probe.iso,id=probe,format=raw,media=cdrom,readonly=on" -device scsi-cd,drive=probe \
  -device virtio-serial-pci,id=lockbus \
  -chardev "socket,id=lockproof,path=$work/lock.sock,server=on,wait=off" \
  -device virtserialport,bus=lockbus.0,chardev=lockproof,name=org.melania.qemu.ordinary-lock-proof &
vm=$!
if ! python3 "$root/observe-qemu-native-lock-virtio.py" "$work/lock.sock" "$report/serial.log" > "$report/host.log" 2>&1; then
  cat "$report/host.log"
  tail -n 150 "$report/serial.log"
  exit 1
fi
wait "$vm"
vm=''
cat "$report/host.log"
