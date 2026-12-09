#!/usr/bin/env bash
# Exact disposable Linux/QEMU observer; not a compositor, KMS, or host tool.
set -euo pipefail
[[ "${MELANIA_QEMU_DRM_PARENT_REBIND:-}" == YES_DISPOSABLE_QEMU && "$#" == 3 ]] ||
  { echo 'Requires explicit disposable opt-in and IMAGE EXPECTED_SHA256 NEW_REPORT_DIRECTORY' >&2; exit 78; }
[[ "$(uname -m)" == x86_64 && "$2" =~ ^[0-9a-f]{64}$ ]] ||
  { echo 'Requires x86_64 and externally pinned SHA256' >&2; exit 78; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
image="$(realpath -e -- "$1")"
[[ -f "$image" && "$(sha256sum -- "$image" | cut -d' ' -f1)" == "$2" ]] ||
  { echo 'Guest image hash mismatch' >&2; exit 78; }
for tool in qemu-img qemu-system-x86_64 cloud-localds python3 timeout; do command -v "$tool" >/dev/null; done
mkdir -m 0700 -- "$3"
report="$(realpath -- "$3")"
work="$(mktemp -d)"
observer=''
trap 'if [[ -n "$observer" ]]; then kill -TERM "$observer" 2>/dev/null || true; fi; rm -rf -- "$work"' EXIT
cd "$work"
qemu-img create -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
printf 'instance-id: melania-drm-driver-rebind\nlocal-hostname: melania-rebind-qemu\n' > meta-data
parent="$(base64 -w0 "$root/scripts/qemu-drm-parent-witness.py")"
guest="$(base64 -w0 "$root/scripts/qemu-drm-driver-rebind-guest.py")"
cat > user-data <<CLOUD
#cloud-config
package_update: false
package_upgrade: false
ssh_pwauth: false
write_files:
  - path: /opt/melania-rebind/qemu-drm-parent-witness.py
    permissions: '0600'
    encoding: b64
    content: $parent
  - path: /opt/melania-rebind/qemu-drm-driver-rebind-guest.py
    permissions: '0600'
    encoding: b64
    content: $guest
runcmd:
  - [ bash, -c, 'code=0; MELANIA_QEMU_DRM_PARENT_REBIND=YES_DISPOSABLE_QEMU timeout --signal=TERM --kill-after=3s 30s python3 /opt/melania-rebind/qemu-drm-driver-rebind-guest.py --isolated-driver-rebind > /dev/ttyS0 2>&1 || code=\$?; echo MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=\$code > /dev/ttyS0; sync; poweroff -f' ]
CLOUD
cloud-localds seed.iso user-data meta-data
printf '%s\n' "$2" > "$report/image.sha256"
git -C "$root" rev-parse HEAD > "$report/checkout-sha.txt"
qemu-system-x86_64 --version > "$report/qemu-version.txt"
(cd "$root"; sha256sum scripts/{qemu-drm-parent-witness.py,qemu-drm-driver-rebind-guest.py,check-qemu-drm-driver-rebind.py,run-qemu-drm-driver-rebind.sh}) > "$report/source.sha256"
: > "$report/serial.log"
python3 "$root/scripts/check-qemu-drm-driver-rebind.py" --report "$report" \
  --qmp "$work/rebind-qmp.sock" --barrier "$work/rebind-arm.sock" --timeout 1200 > "$report/host.log" 2>&1 &
observer=$!
code=0
timeout --signal=TERM --kill-after=5s 1260s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -smbios type=1,manufacturer=QEMU,product=Melania-Rebind-QEMU-Disposable \
  -display none -vga none -device virtio-vga,id=melania-rebind-gpu,bus=pcie.0,addr=0x5,max_outputs=1 \
  -qmp "unix:$work/rebind-qmp.sock,server=on,wait=off" -monitor none -serial "file:$report/serial.log" -no-reboot \
  -device virtio-serial-pci,id=rebind-bus \
  -chardev "socket,id=rebind-arm,path=$work/rebind-arm.sock,server=on,wait=off" \
  -device virtserialport,bus=rebind-bus.0,chardev=rebind-arm,name=org.melania.qemu.drm-parent-rebind \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -nic none > "$report/qemu.log" 2>&1 || code=$?
if ((code!=0)); then echo "Disposable QEMU exited $code" >&2; exit 1; fi
wait "$observer"
observer=''
python3 "$root/scripts/check-qemu-drm-driver-rebind.py" --report "$report" | tee "$report/verified.txt"
