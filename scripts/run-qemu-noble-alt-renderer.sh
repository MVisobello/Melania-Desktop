#!/usr/bin/env bash
# Separate .5 diagnostic, positive offline loader prerequisite required. Never use host seat.
set -euo pipefail
[[ "${MELANIA_QEMU_ALT_FRESH_RENDERER:-}" == YES_DISPOSABLE_QEMU && "$#" == 5 ]] ||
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
boot_mode=PINNED_NOBLE_NO_FBDEV
renderer_mode=YES_DISPOSABLE_QEMU
guest_timeout=205s # .5 preflight plus the existing inner 8 s and B/G limits
bundle="$(realpath -e -- "${MELANIA_NOBLE_ALT_SEED_BUNDLE:?missing exact signed .5 seed}")"
policy="$(realpath -e -- "${MELANIA_NOBLE_ALT_LOADER_POLICY:?missing measured policy}")"
positive="$(realpath -e -- "${MELANIA_NOBLE_ALT_LOADER_ARCHIVE:?missing actual positive loader evidence}")"
boot_pin="$(realpath -e -- "${MELANIA_NOBLE_ALT_BOOT_RECORD:?missing exact proved boot record}")"
plan="$root/docs/NATIVE-QEMU-NOBLE-MESA-20261209-ALT.json"
bundle_sha=bd9541d461cd625c5f3ab150d7c7370f2fda994c2744057d4080aa0974859358
python3 "$root/scripts/check-qemu-noble-alt-renderer-loader.py" "$positive" "$policy" \
  > "$report/noble-alt-loader-prerequisite.txt"
[[ "$helper_sha" == 09fae09d145340f123a08db250d2c75653c6fc676fe7efd73f8bee4c690234de ]]
printf '%s  %s\n' "$bundle_sha" "$bundle" \
  be82fb7b8d5bf6a8c6ad306abb93ea6aa9ce0abd4cd073e0c67459f7a528a72c "$boot_pin" \
  fcda097ed4d4bc32736120b9955fb18b272d2a81b0b8be6db0fd1ad3c19bdd78 "$plan" | sha256sum -c
bundle_bytes="$(wc -c < "$bundle")"
((bundle_bytes > 0 && bundle_bytes <= 48 * 1024 * 1024 && bundle_bytes % 512 == 0))
cp --reflink=auto -- "$bundle" payload.raw
printf '%s  %s\n' "$bundle_sha" payload.raw | sha256sum -c
printf '%s\n' 'noble-alt-25.2.8-0ubuntu0.24.04.5' > "$report/renderer-profile.txt"
mapfile -t boot_hashes < "$boot_pin"
[[ "${#boot_hashes[@]}" == 2 ]]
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
    printf '%s  %s\n' "${boot_hashes[0]}" direct-vmlinuz "${boot_hashes[1]}" direct-initrd | sha256sum -c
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
alt_console="$(base64 -w0 "$root/scripts/qemu-noble-alt-renderer-console.py")"
alt_loader="$(base64 -w0 "$root/scripts/qemu-noble-alt-loader-only-guest.py")"
alt_policy="$(base64 -w0 "$policy")"
alt_plan="$(base64 -w0 "$plan")"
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
  - path: /opt/melania-rebind/alt-console.py
    permissions: '0600'
    encoding: b64
    content: $alt_console
  - path: /opt/melania-loader-only/guest.py
    permissions: '0600'
    encoding: b64
    content: $alt_loader
  - path: /opt/melania-loader-only/policy.json
    permissions: '0600'
    encoding: b64
    content: $alt_policy
  - path: /opt/melania-loader-only/mesa-plan.json
    permissions: '0600'
    encoding: b64
    content: $alt_plan
  - path: /opt/melania-loader-only/fresh-black
    permissions: '0700'
    encoding: b64
    content: $exe
  - path: /opt/melania-loader-only/seatd.deb
    permissions: '0600'
    encoding: b64
    content: $seatd
  - path: /opt/melania-loader-only/libseat1.deb
    permissions: '0600'
    encoding: b64
    content: $library
runcmd:
  - [ bash, -c, 'code=0; MELANIA_QEMU_FRESH_BLACK=YES_DISPOSABLE_QEMU MELANIA_QEMU_FRESH_BLACK_BOOT=$boot_mode MELANIA_QEMU_FRESH_RENDERER=$renderer_mode MELANIA_QEMU_FRESH_RENDERER_PROFILE=NOBLE_SIGNED_MESA_05 MELANIA_NOBLE_ALT_BUNDLE_BYTES=$bundle_bytes MELANIA_QEMU_DRM_PARENT_REBIND=YES_DISPOSABLE_QEMU timeout --signal=TERM --kill-after=3s $guest_timeout python3 /opt/melania-rebind/alt-console.py --isolated-alt-console > /dev/ttyS0 2>&1 || code=\$?; echo MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=\$code > /dev/ttyS0; sync; poweroff -f' ]
CLOUD
[[ "$(wc -c < user-data)" -le 1048576 ]]
cloud-localds seed.iso user-data meta-data
printf '%s\n' "$image_sha" > "$report/image.sha256"
printf '%s  %s\n' "$helper_sha" fresh-black "$seat_sha" seatd.deb "$lib_sha" libseat1.deb > "$report/payload.sha256"
git -C "$root" rev-parse HEAD > "$report/checkout-sha.txt"
qemu-system-x86_64 --version > "$report/qemu-version.txt"
(cd "$root"; sha256sum scripts/{qemu-drm-parent-witness.py,qemu-drm-driver-rebind-guest.py,check-qemu-drm-driver-rebind.py,run-qemu-drm-fresh-black.sh,run-qemu-drm-fresh-black-host.py,qemu-drm-fresh-black-guest.py,qemu-drm-rebind-black.c,check-qemu-drm-rebind-black.py}) > "$report/source.sha256"
(cd "$root"; sha256sum scripts/{qemu-drm-fresh-gles.c,qemu-drm-fresh-gles.h,qemu-noble-alt-loader-only-guest.py,qemu-noble-alt-renderer-console.py,check-qemu-noble-alt-renderer-loader.py,run-qemu-noble-alt-renderer.sh} docs/NATIVE-QEMU-NOBLE-MESA-20261209-ALT.json) >> "$report/source.sha256"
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
  -drive if=none,file=payload.raw,id=loader-payload,format=raw,readonly=on \
  -device virtio-blk-pci,drive=loader-payload,serial=melania-mesa-bundle \
  -nic none > "$report/qemu.log" 2>&1 || code=$?
if ((code!=0)); then echo "Disposable QEMU exited $code" >&2; exit 1; fi
printf '%s  %s\n' "$image_sha" "$image" | sha256sum -c
wait "$observer"
observer=''
python3 "$root/scripts/run-qemu-drm-fresh-black-host.py" --report "$report" | tee "$report/verified.txt"
