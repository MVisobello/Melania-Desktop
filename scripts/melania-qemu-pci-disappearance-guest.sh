#!/usr/bin/env bash
# This root-only fixture removes one predetermined virtual PCI function.
set -euo pipefail
fail() { printf 'MELANIA_QEMU_NATIVE_FAIL=pci_disappearance_%s\n' "$*"; exit 1; }
[[ "${1:-}" == --pci-disappearance-only && "$EUID" == 0 &&
   "$(cat /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name)" == *QEMU* ]] ||
  fail 'not_explicit_disposable_qemu'
port=/dev/virtio-ports/org.melania.qemu.pci-disappearance
node=/dev/dri/card0
drm=/sys/class/drm/card0
pci=/sys/bus/pci/devices/0000:00:05.0
[[ -c "$port" && -c /dev/tty1 && -c "$node" && -L "$pci" && -w "$pci/remove" &&
   "$(cat "$pci/vendor")" == 0x1af4 && "$(cat "$pci/device")" == 0x1050 &&
   "$(basename "$(readlink -f "$pci/driver")")" == virtio-pci ]] || fail 'untrusted_virtual_pci_fixture'
pci_real="$(readlink -e "$pci")"
drm_real="$(readlink -e "$drm")"
[[ "$drm_real" == "$pci_real/"* && "$(readlink -e "$drm/device")" == "$pci_real" &&
   "$(cat "$drm-Virtual-1/status")" == connected && "$(cat "$drm-Virtual-1/enabled")" == enabled ]] ||
  fail 'wrong_active_virtual_card'
[[ "$(find /dev/dri -maxdepth 1 -type c -name 'card*' -printf '%f\n')" == card0 ]] ||
  fail 'ambiguous_primary_card'
drm_number="$(cat "$drm/dev")"
[[ "$drm_number" == 226:0 ]] || fail 'untrusted_primary_device_number'

mkdir -p /mnt/melania-native
mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_BIN /mnt/melania-native
native=/mnt/melania-native/melania-native
client=/mnt/melania-native/melania-continuous-client
[[ -x "$native" && -x "$client" ]] || fail 'missing_real_binaries'
install -d -m0700 /run/melania-native-qemu
export LIBSEAT_BACKEND=seatd XDG_RUNTIME_DIR=/run/melania-native-qemu MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM
unset DISPLAY WAYLAND_DISPLAY
systemctl start seatd
seatd_pid="$(systemctl show -p MainPID --value seatd)"
[[ "$seatd_pid" =~ ^[1-9][0-9]*$ ]] || fail 'missing_seatd'
work="$(mktemp -d)"
server_pid='' client_pid='' monitor=''
trap 'for pid in "$server_pid" "$client_pid" "$monitor"; do [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true; done; for log in server client udev; do [[ ! -f "$work/$log" ]] || cat "$work/$log"; done; rm -rf "$work"' EXIT
stdbuf -oL udevadm monitor --kernel --subsystem-match=drm > "$work/udev" 2>&1 &
monitor=$!
for _ in $(seq 1 50); do
  grep -Fq 'KERNEL - the kernel uevent' "$work/udev" && break
  sleep .02
done
grep -Fq 'KERNEL - the kernel uevent' "$work/udev" || fail 'kernel_monitor_not_ready'
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_KMS_REVOKE_DRAIN_PROBE=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_PCI_DISAPPEARANCE_PROBE=YES_DISPOSABLE_QEMU \
  strace -D -f -s 256 -yy -ttt -e trace=ioctl,write -o "$work/trace" \
    "$native" --experimental-wayland-seat < /dev/tty1 > "$work/server" 2>&1 &
server_pid=$!
await_log() {
  local file=$1 pattern=$2 i
  for i in $(seq 1 100); do
    grep -Eq "$pattern" "$file" && return 0
    kill -0 "$server_pid" 2>/dev/null || return 1
    sleep .05
  done
  return 1
}
await_log "$work/server" '^MELANIA_NATIVE_WAYLAND_SOCKET_READY=.+' || fail 'bridge_not_ready'
[[ "$(readlink -e "/proc/$server_pid/exe")" == "$native" ]] || fail 'trace_not_direct_server'
grep -Fqx "MELANIA_NATIVE_SEAT_DRM_CARD=$node" "$work/server" || fail 'bridge_wrong_card'
ls -l "/proc/$server_pid/fd" | grep -q " -> $node$" || fail 'bridge_no_owned_drm_fd'
socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/server")"
MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 WAYLAND_DISPLAY="$socket" \
  timeout --signal=TERM --kill-after=2s 20s "$client" > "$work/client" 2>&1 &
client_pid=$!
await_log "$work/server" '^MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true$' || fail 'real_ack_not_held'
grep -Fqx 'MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=1' "$work/server" || fail 'unverified_pre_loss_kms'
# The host releases this one-byte barrier only after a real QMP raster.
echo MELANIA_QEMU_PCI_DISAPPEARANCE_PRELOSS_RASTER_READY=true
exec 8<"$port"
IFS= read -r -N1 -t 2 key <&8 && [[ "$key" == G ]] || fail 'invalid_qmp_raster_receipt'
exec 8<&-
[[ "$(readlink -e "$pci")" == "$pci_real" && "$(readlink -e "$drm")" == "$drm_real" &&
   "$(cat "$drm/dev")" == "$drm_number" ]] || fail 'pci_identity_changed_before_disappearance'
printf '1\n' > "$pci/remove" || fail 'kernel_pci_remove_failed'
for _ in $(seq 1 100); do
  [[ ! -e "$node" && ! -e "$drm" && ! -e "$pci" ]] && break
  sleep .025
done
[[ ! -e "$node" && ! -e "$drm" && ! -e "$pci" ]] || fail 'pci_or_drm_node_not_removed'
grep -F ' remove ' "$work/udev" | grep -Fq "${drm_real#/sys} (drm)" || fail 'missing_selected_kernel_drm_remove'
echo "MELANIA_QEMU_PCI_DISAPPEARANCE_SELECTED_FUNCTION_AND_DRM_ABSENT=0000:00:05.0:$drm_number"
for _ in $(seq 1 100); do
  kill -0 "$server_pid" 2>/dev/null || break
  sleep .05
done
! kill -0 "$server_pid" 2>/dev/null || fail 'revoked_server_still_live'
saved_pid="$server_pid"
server_code=0 client_code=0
wait "$server_pid" || server_code=$?
server_pid=''
wait "$client_pid" || client_code=$?
client_pid=''
[[ "$server_code:$client_code" == 1:1 && ! -e "/proc/$saved_pid/fd" && -d "/proc/$seatd_pid/fd" ]] ||
  fail "unexpected_exit_or_fd_inventory_${server_code}_${client_code}"
! ls -l "/proc/$seatd_pid/fd" | grep -q " -> $node" || fail 'seatd_retained_removed_node'
echo MELANIA_QEMU_PCI_DISAPPEARANCE_PROCESSES_AND_OLD_DRM_FDS_RETIRED=true
python3 - "$work/server" "$work/client" "$work/trace" <<'PY_EVIDENCE'
import re
import sys
from pathlib import Path
server,client,trace=(Path(p).read_text(errors="replace").splitlines() for p in sys.argv[1:])
# Retain syscall evidence even when a later acceptance assertion fails.
for line in trace:
    if "DRM_IOCTL" in line or "TERMINAL_KMS_AUTHORITY_REVOKED" in line or "REVOCATION_ACK_HELD" in line:
        print("MELANIA_QEMU_PCI_DISAPPEARANCE_SYSCALL="+line)
def marker(text):
    [i]=[i for i,line in enumerate(server) if line==text]
    return i
def marked(prefix):
    [i]=[i for i,line in enumerate(server) if line.startswith(prefix)]
    return i
assert marker("MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=1") < marker("MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true")
origins={
    "MELANIA_NATIVE_PCI_LOSS_SOURCE=live-node-identity": "live-node-identity",
    "MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED=Removed": "udev-removed",
    "MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED=Changed": "udev-changed",
}
[(origin,source)]=[(i,origins[line]) for i,line in enumerate(server) if line in origins]
authority=marker("MELANIA_NATIVE_TERMINAL_KMS_AUTHORITY_REVOKED=true")
assert origin < authority < marked("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR=")
print("MELANIA_QEMU_PCI_DISAPPEARANCE_FENCE_SOURCE="+source)
assert marker("MELANIA_RUST_KMS_REVOCATION_ACK_CANCELED=true") < marked("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR=")
assert marked("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR=") < marker("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true")
assert not any("CONTINUOUS_FRAME_ACKED=" in l or "CONTINUOUS_KMS_ACK=" in l or
               "KMS_RESTORE_VERIFIED=true" in l or "PERSISTENT_KMS_SHUTDOWN_OK=true" in l
               for l in server)
assert not any("CLIENT_ACKED=" in line for line in client)
[held]=[i for i,line in enumerate(trace) if 'write(1' in line and "MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true" in line]
# Frame 1 is the initial modeset in this CPU presenter, not a page flip.
# Demand the same exact live primary FD and worker thread for the successful
# SETCRTC and following GETCRTC before the held callback. The bridge's
# independent route/FB receipt above proves what the driver read back.
def initial_modeset_and_readback(lines):
    live_primary_ok=re.compile(
        r"^(\d+)\s+\d+\.\d+ ioctl\((\d+)</dev/dri/card0<char 226:0>>, "
        r"DRM_IOCTL_MODE_(SETCRTC|GETCRTC), .+\) = 0$")
    calls=[(i, m[1], m[2], m[3]) for i,line in enumerate(lines)
           if (m:=live_primary_ok.fullmatch(line))]
    sets=[(i,tid,fd) for i,tid,fd,call in calls if call=="SETCRTC"]
    if len(sets)!=1:
        return False
    start,owner,descriptor=sets[0]
    return any(i>start and (tid,fd,call)==(owner,descriptor,"GETCRTC")
               for i,tid,fd,call in calls)
assert initial_modeset_and_readback(trace[:held])
assert any("ioctl(" in line and ("DRM_IOCTL_AUTH_MAGIC" in line or "DRM_IOCTL_MODE_GET" in line)
           and "/dev/dri/card0" in line for line in trace[held:])
# Kernel detects the disappearing node via query, but no stale write is
# allowed as soon as the real KMS receipt has been parked by our worker.
mutating=re.compile(r"DRM_IOCTL_MODE_(?:SET|PAGE_FLIP|ATOMIC|RMFB|CLOSEFB)|DRM_IOCTL_SET_MASTER")
assert not any(("ioctl(" in line or "ioctl resumed" in line) and mutating.search(line) for line in trace[held:])
print("MELANIA_QEMU_PCI_DISAPPEARANCE_NO_STALE_KMS_WRITE=true")
PY_EVIDENCE
echo MELANIA_QEMU_PCI_DISAPPEARANCE_TERMINAL_PASS=true
