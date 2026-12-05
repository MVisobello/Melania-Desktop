#!/usr/bin/env bash
# Real Linux ACPI S3 suspend inside a disposable guest. Never suspend the
# host. No compositor, physical GPU, external monitor or login claim.
set -Eeuo pipefail
umask 077
if [[ "${MELANIA_QEMU_NATIVE_VM:-}" != YES_DISPOSABLE_QEMU ]]; then
  printf '%s\n' 'Refusing system-sleep test without disposable QEMU opt-in' >&2
  exit 78
fi
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source_mode="${MELANIA_QEMU_SLEEP_SOURCE:-kernel}"
qmp_flags=()
case "$source_mode" in
  kernel) binary="$root/target/debug/melania-native-sleep-evidence" ;;
  logind)
    binary="$root/target/debug/melania-native-logind-sleep-evidence"
    qmp_flags+=(--require-logind)
    ;;
  *) echo "Invalid sleep source: $source_mode" >&2; exit 78 ;;
esac
[[ -x "$binary" ]] || { echo "Build the $source_mode sleep probe first" >&2; exit 78; }
report="${MELANIA_QEMU_NATIVE_REPORT_DIR:-$root/reports/qemu-system-sleep-$source_mode}"
mkdir -p "$report"
report="$(realpath "$report")"
work="$(mktemp -d -t melania-qemu-sleep-XXXXXXXX)"
wake_pid=''
trap '[[ -z "$wake_pid" ]] || kill -TERM "$wake_pid" 2>/dev/null || true; rm -rf "$work"' EXIT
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
[[ -w /sys/power/state && -w /sys/power/mem_sleep ]] || fail missing_guest_power_interface
grep -qw mem /sys/power/state && grep -qw deep /sys/power/mem_sleep || fail missing_suspend_to_ram
printf '%s\n' deep > /sys/power/mem_sleep || fail cannot_select_deep_suspend
grep -Fq '[deep]' /sys/power/mem_sleep || fail wrong_system_sleep_mode
boot_id="$(cat /proc/sys/kernel/random/boot_id)"
work="$(mktemp -d -t melania-guest-sleep-XXXXXXXX)"
observer=''
trap '[[ -z "$observer" ]] || kill -TERM "$observer" 2>/dev/null || true; rm -rf "$work"' EXIT
source_mode="$(cat /mnt/melania-native-sleep/sleep-source)"
case "$source_mode" in kernel|logind) ;; *) fail invalid_sleep_source ;; esac
timeout --kill-after=2s 25s /mnt/melania-native-sleep/probe 25 > "$work/clock.log" 2>&1 &
observer=$!
for _ in $(seq 1 50); do
  grep -Fqx 'MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true' "$work/clock.log" && break
  kill -0 "$observer" 2>/dev/null || break
  sleep .1
done
grep -Fqx 'MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true' "$work/clock.log" || fail clock_probe_not_ready
log 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true'
# Kernel ACPI S3, not a VT change or a host VM freeze. The isolated
# private QMP observer checks the "suspended" state before waking it.
if [[ "$source_mode" == logind ]]; then
  busctl --system --timeout=10s call org.freedesktop.login1 /org/freedesktop/login1 \
    org.freedesktop.login1.Manager Suspend b false || fail logind_suspend_request
else
  printf '%s\n' mem > /sys/power/state || fail guest_suspend_to_ram_failed
fi
status=0
wait "$observer" || status=$?
observer=''
cat "$work/clock.log" > /dev/ttyS0
((status==0)) || fail "no_confirmed_sleep_gap_exit_$status"
[[ "$(cat /proc/sys/kernel/random/boot_id)" == "$boot_id" ]] || fail guest_rebooted
dmesg --color=never | grep -E 'PM: suspend (entry|exit)' > "$work/kernel-sleep.log" || fail power_log_missing
cat "$work/kernel-sleep.log" > /dev/ttyS0
awk '/PM: suspend entry \(deep\)/ {entered=NR}
     /PM: suspend exit/ {if (entered && NR>entered) complete++}
     END{exit complete!=1}' "$work/kernel-sleep.log" || fail no_matching_suspend_resume
awk -F= '/^MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS=[0-9]+$/ {
  if ($2>=1000000000 && $2<30000000000) n++
} END{exit n!=1}' "$work/clock.log" || fail invalid_suspended_duration
log 'MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true'
log 'MELANIA_NATIVE_SESSION_READY=false'
GUEST
cp "$binary" probe
printf '%s\n' "$source_mode" > sleep-source
genisoimage -quiet -rock -V MELANIASLEEP -o payload.iso guest.sh probe sleep-source
cat > user-data <<'USER'
#cloud-config
runcmd:
  - [mkdir, -p, /mnt/melania-native-sleep]
  - [mount, -o, ro, /dev/disk/by-label/MELANIASLEEP, /mnt/melania-native-sleep]
  - [bash, -c, 'code=0; MELANIA_QEMU_SYSTEM_SLEEP=YES_DISPOSABLE_QEMU bash /mnt/melania-native-sleep/guest.sh || code=$?; sync || code=$?; echo MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=$code > /dev/ttyS0']
USER
printf 'instance-id: melania-native-disposable-suspend\nlocal-hostname: melania-suspend-qemu\n' > meta-data
cloud-localds seed.iso user-data meta-data
serial="$report/serial.log"
: > "$serial"
python3 "$root/scripts/wake-qemu-native-sleep.py" \
  --qmp "$work/wake-qmp.sock" --serial "$serial" --timeout 465 "${qmp_flags[@]}" \
  > "$report/qmp-wake.log" 2>&1 &
wake_pid=$!
status=0
timeout --signal=TERM --kill-after=10s 520s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 2048 \
  -display none -vga none -serial "file:$serial" -monitor none -no-reboot \
  -qmp "unix:$work/wake-qmp.sock,server=on,wait=off" \
  -global ICH9-LPC.disable_s3=0 -rtc base=utc,clock=host \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -net none || status=$?
wake_status=0
if ((status!=0)); then kill -TERM "$wake_pid" 2>/dev/null || true; fi
wait "$wake_pid" || wake_status=$?
wake_pid=''
cat "$report/qmp-wake.log"
sed 's/\r$//' "$serial" > "$report/serial.normalized.log"
cat "$report/serial.normalized.log"
((status==0)) || { printf 'Disposable QEMU exited %s\n' "$status" >&2; exit 1; }
((wake_status==0)) || { printf 'QMP wake observer exited %s\n' "$wake_status" >&2; exit 1; }
grep -Fqx 'MELANIA_QEMU_ACPI_S3_SUSPENDED=true' "$report/qmp-wake.log"
grep -Fqx 'MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true' "$report/qmp-wake.log"
grep -Fqx 'MELANIA_QEMU_POST_RESUME_TEARDOWN=true' "$report/qmp-wake.log"
! grep -Fq 'Kernel panic' "$report/serial.normalized.log" ||
  { echo 'Guest kernel panicked' >&2; exit 1; }
for marker in 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true' \
              'MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true' \
              'MELANIA_NATIVE_SESSION_READY=false' \
              'MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0'; do
  grep -Fqx "$marker" "$report/serial.normalized.log" ||
    { echo "Missing real guest receipt: $marker" >&2; exit 1; }
done
