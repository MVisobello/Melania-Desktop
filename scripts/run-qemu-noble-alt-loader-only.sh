#!/usr/bin/env bash
# Separate disposable path. No inherited rebind, graphics helper or QMP work.
set -euo pipefail
umask 077
[[ $# == 7 && "${MELANIA_QEMU_LOADER_ONLY:-}" == YES_DISPOSABLE_QEMU ]] || exit 78
root="$(cd -- "$(dirname -- "$0")/.." && pwd)"
image="$(realpath -e -- "$1")"
bundle="$(realpath -e -- "$2")"
helper="$(realpath -e -- "$3")"
seat="$(realpath -e -- "$4")"
policy="$(realpath -e -- "$5")"
boot_pin="$(realpath -e -- "$6")"
report="$7"
mkdir -m 0700 -- "$report"
report="$(realpath -- "$report")"
img_sha=04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94
plan="$root/docs/NATIVE-QEMU-NOBLE-MESA-20261209-ALT.json"
checked() {
    [[ "$2" =~ ^[0-9a-f]{64}$ && -f "$1" && ! -L "$1" ]]
    [[ "$(sha256sum -- "$1" | cut -d' ' -f1)" == "$2" ]]
}
checked "$image" "$img_sha"
checked "$bundle" "${MELANIA_NOBLE_ALT_BUNDLE_SHA256:?}"
bundle_bytes="$(wc -c < "$bundle")"
((bundle_bytes > 0 && bundle_bytes <= 48 * 1024 * 1024 && bundle_bytes % 512 == 0))
checked "$policy" "${MELANIA_NOBLE_ALT_POLICY_SHA256:?}"
checked "$helper" "${MELANIA_NOBLE_ALT_HELPER_SHA256:?}"
checked "$plan" fcda097ed4d4bc32736120b9955fb18b272d2a81b0b8be6db0fd1ad3c19bdd78
checked "$seat/seatd.deb" 63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a
checked "$seat/libseat1.deb" d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f
# These two source boot-file digests are produced separately using the same
# authenticated image and private read-only appliance as the other harness.
checked "$boot_pin" "${MELANIA_NOBLE_ALT_BOOT_RECORD_SHA256:?}"
mapfile -t boot < "$boot_pin"
[[ "${#boot[@]}" == 2 ]]
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
cd "$work"
kernel=6.8.0-147-generic
cmdline='root=LABEL=cloudimg-rootfs ro console=tty1 console=ttyS0 drm_kms_helper.fbdev_emulation=0'
LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg   timeout --signal=TERM --kill-after=5s 240s guestfish --ro --format=qcow2 -a "$image" -i <<BOOT
download /boot/vmlinuz-$kernel direct-vmlinuz
download /boot/initrd.img-$kernel direct-initrd
BOOT
checked direct-vmlinuz "${boot[0]}"
checked direct-initrd "${boot[1]}"
checked "$image" "$img_sha"
qemu-img create -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
printf 'instance-id: melania-noble-loader-only\nlocal-hostname: melania-noble-loader\n' > meta-data
printf '#cloud-config\npackage_update: false\npackage_upgrade: false\nssh_pwauth: false\nwrite_files:\n' > user-data
seed_file() {
    printf '  - path: /opt/melania-loader-only/%s\n    permissions: '\''0600'\''\n    encoding: b64\n    content: ' "$1"
    base64 -w0 -- "$2"
    printf '\n'
}
{
    seed_file guest.py "$root/scripts/qemu-noble-alt-loader-only-guest.py"
    seed_file fresh-black "$helper"
    seed_file seatd.deb "$seat/seatd.deb"
    seed_file libseat1.deb "$seat/libseat1.deb"
    seed_file policy.json "$policy"
    seed_file mesa-plan.json "$plan"
      printf "runcmd:\n  - [ bash, -c, 'code=0; echo MELANIA_NOBLE_ALT_LOADER_STAGE=runcmd > /dev/ttyS0; MELANIA_QEMU_LOADER_ONLY=YES_DISPOSABLE_QEMU timeout --signal=TERM --kill-after=3s 170s python3 /opt/melania-loader-only/guest.py --policy-sha %s --bundle-sha %s --bundle-bytes %s > /dev/ttyS0 2>&1 || code=\$?; echo MELANIA_NOBLE_ALT_LOADER_ONLY_EXIT=\$code > /dev/ttyS0; sync; poweroff -f' ]\n" \
      "$MELANIA_NOBLE_ALT_POLICY_SHA256" "$MELANIA_NOBLE_ALT_BUNDLE_SHA256" "$bundle_bytes"
} >> user-data
# Keep NoCloud small; present only the separately sealed exact package
# bytes as a read-only raw disk (no filesystem, mount or shared host path).
[[ "$(wc -c < user-data)" -le 1048576 ]]
cloud-localds seed.iso user-data meta-data
cp --reflink=auto -- "$bundle" payload.raw
checked payload.raw "$MELANIA_NOBLE_ALT_BUNDLE_SHA256"
qemu_status=0
timeout --signal=TERM --kill-after=5s 800s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -kernel direct-vmlinuz -initrd direct-initrd -append "$cmdline" \
  -smbios type=1,manufacturer=QEMU,product=Melania-Noble-Loader-Only \
  -display none -vga none -device virtio-vga \
  -monitor none -serial "file:$report/serial.log" -no-reboot \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.raw,id=loader-payload,format=raw,readonly=on \
  -device virtio-blk-pci,drive=loader-payload,serial=melania-mesa-bundle \
  -nic none > "$report/qemu.log" 2>&1 || qemu_status=$?
checked "$image" "$img_sha"
# Preserve only a bounded, whitelisted diagnostic before propagating failure.
python3 "$root/scripts/verify-qemu-noble-alt-loader-receipt.py" --classify "$qemu_status" \
  "$report/serial.log" "$report/qemu.log" > "$report/boot-status.json"
if ((qemu_status)); then
    exit "$qemu_status"
fi
python3 "$root/scripts/verify-qemu-noble-alt-loader-receipt.py" "$policy" "$report/serial.log" > "$report/verified.json"
