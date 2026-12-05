#!/usr/bin/env bash
# Real Linux suspend-to-idle inside a disposable guest. Never suspend the
# host. No compositor, physical GPU, external monitor or login claim.
set -Eeuo pipefail
umask 077
if [[ "${MELANIA_QEMU_NATIVE_VM:-}" != YES_DISPOSABLE_QEMU ]]; then
  printf '%s\n' 'Refusing system-sleep test without disposable QEMU opt-in' >&2
  exit 78
fi
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="$root/target/debug/melania-native-sleep-evidence"
[[ -x "$binary" ]] || { echo 'Build the native passive clock probe first' >&2; exit 78; }
report="${MELANIA_QEMU_NATIVE_REPORT_DIR:-$root/reports/qemu-system-sleep}"
mkdir -p "$report"
report="$(realpath "$report")"
work="$(mktemp -d -t melania-qemu-sleep-XXXXXXXX)"
trap 'rm -rf "$work"' EXIT
cd "$work"
base=https://cloud-images.ubuntu.com/noble/current
name=noble-server-cloudimg-amd64.img
curl --retry 3 --connect-timeout 15 --max-time 300 -fsSL "$base/SHA256SUMS" -o sums
curl --retry 3 --connect-timeout 15 --max-time 300 -fsSL "$base/$name" -o "$name"
awk -v name="$name" '$2==name || $2=="*"name {print $1"  "name; n++} END{exit n!=1}' sums > verify.sha256
sha256sum -c verify.sha256
qemu-img create -q -f qcow2 -F qcow2 -b "$work/$name" overlay.qcow2
qemu-img resize -q overlay.qcow2 +2G
cat > guest.sh <<'GUEST'
#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
fail() { printf 'MELANIA_QEMU_SYSTEM_SLEEP_FAIL=%s\n' "$*" > /dev/ttyS0; exit 1; }
log() { printf '%s\n' "$*" > /dev/ttyS0; }
[[ "${MELANIA_QEMU_SYSTEM_SLEEP:-}" == YES_DISPOSABLE_QEMU ]] || fail opt_in
vendor="$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)"
model="$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
[[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* ]] || fail not_disposable_vm
[[ -c /dev/rtc0 && -w /sys/power/state ]] || fail missing_virtual_RTC_or_power_interface
grep -qw freeze /sys/power/state || fail missing_suspend_to_idle
command -v rtcwake >/dev/null || fail rtcwake_unavailable
boot_id="$(cat /proc/sys/kernel/random/boot_id)"
work="$(mktemp -d -t melania-guest-sleep-XXXXXXXX)"
observer=''
trap '[[ -z "$observer" ]] || kill -TERM "$observer" 2>/dev/null || true; rm -rf "$work"' EXIT
/mnt/melania-native-sleep/probe 25 > "$work/clock.log" 2>&1 &
observer=$!
for _ in $(seq 1 50); do
  grep -Fqx 'MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true' "$work/clock.log" && break
  kill -0 "$observer" 2>/dev/null || break
  sleep .1
done
grep -Fqx 'MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true' "$work/clock.log" || fail clock_probe_not_ready
log 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true'
# This is the only sleep command, after the DMI check, in the guest.
# The separate host deadline tears down only this VM if it cannot wake.
status=0
rtcwake -d /dev/rtc0 -m freeze -s 7 > "$work/rtcwake.log" 2>&1 || status=$?
cat "$work/rtcwake.log" > /dev/ttyS0
((status==0)) || fail "guest_rtcwake_exit_$status"
status=0
wait "$observer" || status=$?
observer=''
cat "$work/clock.log" > /dev/ttyS0
((status==0)) || fail "no_confirmed_sleep_gap_exit_$status"
[[ "$(cat /proc/sys/kernel/random/boot_id)" == "$boot_id" ]] || fail guest_rebooted
dmesg --color=never | grep -E 'PM: suspend (entry|exit)' > "$work/kernel-sleep.log" || fail power_log_missing
cat "$work/kernel-sleep.log" > /dev/ttyS0
awk '/PM: suspend entry \(s2idle\)/ {entered=NR}
     /PM: suspend exit/ {if (entered && NR>entered) complete++}
     END{exit complete!=1}' "$work/kernel-sleep.log" || fail no_matching_suspend_resume
awk -F= '/^MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS=[0-9]+$/ {
  if ($2>=1000000000 && $2<30000000000) n++
} END{exit n!=1}' "$work/clock.log" || fail invalid_suspended_duration
log 'MELANIA_QEMU_SYSTEM_SUSPEND_TO_IDLE_PASS=true'
log 'MELANIA_NATIVE_SESSION_READY=false'
GUEST
cp "$binary" probe
genisoimage -quiet -rock -V MELANIASLEEP -o payload.iso guest.sh probe
cat > user-data <<'USER'
#cloud-config
runcmd:
  - [mkdir, -p, /mnt/melania-native-sleep]
  - [mount, -o, ro, /dev/disk/by-label/MELANIASLEEP, /mnt/melania-native-sleep]
  - [bash, -c, 'code=0; MELANIA_QEMU_SYSTEM_SLEEP=YES_DISPOSABLE_QEMU bash /mnt/melania-native-sleep/guest.sh || code=$?; echo MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=$code > /dev/ttyS0; poweroff']
USER
printf 'instance-id: melania-native-disposable-suspend\nlocal-hostname: melania-suspend-qemu\n' > meta-data
cloud-localds seed.iso user-data meta-data
serial="$report/serial.log"
: > "$serial"
status=0
timeout --signal=TERM --kill-after=10s 520s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 2048 \
  -display none -vga none -serial "file:$serial" -monitor none -no-reboot \
  -rtc base=utc,clock=host \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -net none || status=$?
sed 's/\r$//' "$serial" > "$report/serial.normalized.log"
cat "$report/serial.normalized.log"
((status==0)) || { printf 'Disposable QEMU exited %s\n' "$status" >&2; exit 1; }
for marker in 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true' \
              'MELANIA_QEMU_SYSTEM_SUSPEND_TO_IDLE_PASS=true' \
              'MELANIA_NATIVE_SESSION_READY=false' \
              'MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0'; do
  grep -Fqx "$marker" "$report/serial.normalized.log" ||
    { echo "Missing real guest receipt: $marker" >&2; exit 1; }
done
