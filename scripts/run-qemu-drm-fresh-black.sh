#!/usr/bin/env bash
# Off-machine, offline exact fresh-seat diagnostic. Never use a host seat.
set -euo pipefail
[[ "${MELANIA_QEMU_FRESH_BLACK:-}" == YES_DISPOSABLE_QEMU && "$#" == 5 ]] ||
  { echo 'Requires explicit opt-in and IMAGE SEAT_PACKAGE_DIR HELPER HELPER_SHA256 NEW_REPORT_DIRECTORY' >&2; exit 78; }
[[ "$(uname -m)" == x86_64 && "$4" =~ ^[0-9a-f]{64}$ ]] ||
  { echo 'Requires x86_64 and reviewed helper SHA256' >&2; exit 78; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
image="$(realpath -e -- "$1")"
pkgs="$(realpath -e -- "$2")"
helper="$(realpath -e -- "$3")"
helper_sha="$4"
image_sha=04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94
seat_sha=63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a
lib_sha=d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f
[[ -f "$image" && "$(sha256sum -- "$image" | cut -d' ' -f1)" == "$image_sha" &&
   -f "$helper" && "$(sha256sum -- "$helper" | cut -d' ' -f1)" == "$helper_sha" &&
   -f "$pkgs/seatd.deb" && "$(sha256sum -- "$pkgs/seatd.deb" | cut -d' ' -f1)" == "$seat_sha" &&
   -f "$pkgs/libseat1.deb" && "$(sha256sum -- "$pkgs/libseat1.deb" | cut -d' ' -f1)" == "$lib_sha" ]] ||
  { echo 'Pinned Noble image, package or helper hash mismatch' >&2; exit 78; }
for package in seatd libseat1; do
  [[ "$(dpkg-deb -f "$pkgs/$package.deb" Architecture)" == amd64 &&
     "$(dpkg-deb -f "$pkgs/$package.deb" Package)" == "$package" &&
     "$(dpkg-deb -f "$pkgs/$package.deb" Version)" == 0.8.0-1 ]] || exit 78
done
readelf -h "$helper" | grep -q 'Advanced Micro Devices X86-64' || exit 78
for tool in qemu-img qemu-system-x86_64 cloud-localds python3 timeout; do command -v "$tool" >/dev/null; done
mkdir -m 0700 -- "$5"
report="$(realpath -- "$5")"
work="$(mktemp -d)"
observer=''
trap 'if [[ -n "$observer" ]]; then kill -TERM "$observer" 2>/dev/null || true; fi; rm -rf -- "$work"' EXIT
cd "$work"
boot_mode="${MELANIA_QEMU_FRESH_BLACK_BOOT:-}"
renderer_mode="${MELANIA_QEMU_FRESH_RENDERER:-}"
if [[ -n "$renderer_mode" ]]; then
  [[ "$renderer_mode" == YES_DISPOSABLE_QEMU && "$boot_mode" == PINNED_NOBLE_NO_FBDEV ]] || exit 78
  printf '%s\n' "$renderer_mode" > "$report/renderer-profile.txt"
fi
# Neither a malformed string pin nor a partial/changed input reaches the
# already-authenticated Mesa preflight or disposable guest.
require_mesa_digest() {
  local asset="$1" expected="$2" label="$3" actual
  if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
    printf 'MELANIA_HOST_MESA_PREFLIGHT_REFUSED %s pin is not 64 lowercase SHA256 hex characters\n' "$label" >&2
    return 78
  fi
  if ! actual="$(sha256sum -- "$asset" | cut -d' ' -f1)"; then
    printf 'MELANIA_HOST_MESA_PREFLIGHT_REFUSED cannot hash %s\n' "$label" >&2
    return 78
  fi
  if [[ "$actual" != "$expected" ]]; then
    printf 'MELANIA_HOST_MESA_PREFLIGHT_REFUSED %s SHA256 mismatch expected=%s actual=%s\n' \
      "$label" "$expected" "$actual" >&2
    return 78
  fi
}
mesa_files=''
guest_timeout=35s
if [[ -n "$renderer_mode" ]]; then
  guest_timeout=105s  # Offline extraction only; helper and QMP bounds unchanged.
  mesa="$(realpath -e -- "${MELANIA_QEMU_MESA_SOURCE_ROOT:?signed mesa metadata and packages required}")"
  plan="$root/docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json"
  plan_sha=54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7
  bundle_sha=93dfc20b421e207df641426444503fcd20e56019ae6cde5c600608fd45e276ca
  require_mesa_digest "$plan" "$plan_sha" "pinned Noble Mesa plan"
  mkdir -m 0700 "$work/gpg-home"
  # Required signed metadata, exact ABI/symbol and dependency paths before
  # creating overlay, attaching the payload, or executing the actual guest.
  python3 "$root/scripts/check-qemu-noble-mesa-payload.py" --plan "$plan" \
    --metadata "$mesa" --packages "$mesa/debs" --keyring "$mesa/ubuntu-archive-2018.gpg" \
    --cloud-keyring "$mesa/ubuntu-cloud-image.gpg" --gpg-home "$work/gpg-home" \
    --new-prefix "$work/mesa-reference" --base-abi-packages "$mesa/base-debs" \
    --new-base-abi-prefix "$work/base-reference" --write-bundle "$work/mesa-additions.tar" \
    > "$report/mesa-host-preflight.txt"
  require_mesa_digest "$work/mesa-additions.tar" "$bundle_sha" "verified additive Mesa bundle"
  printf '%s  %s\n' "$bundle_sha" mesa-additions.tar "$plan_sha" mesa-plan.json > "$report/mesa-payload.sha256"
  payload_b64="$(base64 -w0 "$work/mesa-additions.tar")"
  plan_b64="$(base64 -w0 "$plan")"
  mesa_files="$(cat <<FILES
  - path: /opt/melania-rebind/mesa-additions.tar
    permissions: '0600'
    encoding: b64
    content: $payload_b64
  - path: /opt/melania-rebind/mesa-plan.json
    permissions: '0600'
    encoding: b64
    content: $plan_b64
FILES
)"
  unset payload_b64 plan_b64
fi
boot_args=()
case "$boot_mode" in
  '') ;;
  PINNED_NOBLE_NO_FBDEV)
    command -v guestfish >/dev/null
    kernel=6.8.0-147-generic
    cmdline='root=LABEL=cloudimg-rootfs ro console=tty1 console=ttyS0 drm_kms_helper.fbdev_emulation=0'
    # Extract the exact original pair from the hash-checked qcow2; read-only
    # virtual appliance, no host block device, loop mount, or libvirt session.
    LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg \
      timeout --signal=TERM --kill-after=5s 240s guestfish --ro --format=qcow2 -a "$image" -i <<BOOT
is-file /boot/vmlinuz-$kernel
download /boot/vmlinuz-$kernel direct-vmlinuz
download /boot/initrd.img-$kernel direct-initrd
BOOT
    [[ -s direct-vmlinuz && -s direct-initrd ]]
    sha256sum direct-vmlinuz direct-initrd > "$report/direct-boot.sha256"
    printf '%s\n' "$cmdline" > "$report/direct-boot-cmdline.txt"
    boot_args=(-kernel "$work/direct-vmlinuz" -initrd "$work/direct-initrd" -append "$cmdline")
    ;;
  *) echo 'Unreviewed fresh-primary boot mode' >&2; exit 78;;
esac
qemu-img create -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
printf 'instance-id: melania-drm-fresh-black\nlocal-hostname: melania-rebind-qemu\n' > meta-data
parent="$(base64 -w0 "$root/scripts/qemu-drm-parent-witness.py")"
guest="$(base64 -w0 "$root/scripts/qemu-drm-driver-rebind-guest.py")"
fresh="$(base64 -w0 "$root/scripts/qemu-drm-fresh-black-guest.py")"
exe="$(base64 -w0 "$helper")"
seatd="$(base64 -w0 "$pkgs/seatd.deb")"
library="$(base64 -w0 "$pkgs/libseat1.deb")"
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
  - path: /opt/melania-rebind/qemu-drm-fresh-black-guest.py
    permissions: '0600'
    encoding: b64
    content: $fresh
  - path: /opt/melania-rebind/fresh-black
    permissions: '0700'
    encoding: b64
    content: $exe
  - path: /opt/melania-rebind/seatd.deb
    permissions: '0600'
    encoding: b64
    content: $seatd
  - path: /opt/melania-rebind/libseat1.deb
    permissions: '0600'
    encoding: b64
    content: $library
$mesa_files
runcmd:
  - [ bash, -c, 'code=0; MELANIA_QEMU_FRESH_BLACK=YES_DISPOSABLE_QEMU MELANIA_QEMU_FRESH_BLACK_BOOT=$boot_mode MELANIA_QEMU_FRESH_RENDERER=$renderer_mode MELANIA_QEMU_DRM_PARENT_REBIND=YES_DISPOSABLE_QEMU timeout --signal=TERM --kill-after=3s $guest_timeout python3 /opt/melania-rebind/qemu-drm-fresh-black-guest.py --isolated-fresh-seat > /dev/ttyS0 2>&1 || code=\$?; echo MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=\$code > /dev/ttyS0; sync; poweroff -f' ]
CLOUD
cloud-localds seed.iso user-data meta-data
printf '%s\n' "$image_sha" > "$report/image.sha256"
printf '%s  %s\n' "$helper_sha" fresh-black "$seat_sha" seatd.deb "$lib_sha" libseat1.deb > "$report/payload.sha256"
git -C "$root" rev-parse HEAD > "$report/checkout-sha.txt"
qemu-system-x86_64 --version > "$report/qemu-version.txt"
(cd "$root"; sha256sum scripts/{qemu-drm-parent-witness.py,qemu-drm-driver-rebind-guest.py,check-qemu-drm-driver-rebind.py,run-qemu-drm-fresh-black.sh,run-qemu-drm-fresh-black-host.py,qemu-drm-fresh-black-guest.py,qemu-drm-rebind-black.c,check-qemu-drm-rebind-black.py}) > "$report/source.sha256"
if [[ -n "$renderer_mode" ]]; then
  (cd "$root"; sha256sum scripts/{qemu-drm-fresh-gles.c,qemu-drm-fresh-gles.h,check-qemu-noble-mesa-payload.py} docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json) >> "$report/source.sha256"
fi
: > "$report/serial.log"
python3 "$root/scripts/run-qemu-drm-fresh-black-host.py" --report "$report" \
  --qmp "$work/rebind-qmp.sock" --barrier "$work/rebind-arm.sock" > "$report/host.log" 2>&1 &
observer=$!
code=0
timeout --signal=TERM --kill-after=5s 1260s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 "${boot_args[@]}" \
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
python3 "$root/scripts/run-qemu-drm-fresh-black-host.py" --report "$report" | tee "$report/verified.txt"
