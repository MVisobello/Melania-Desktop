#!/usr/bin/env bash
# Disposable Ubuntu guest for ordinary lock trusted role + actual KMS optics.
# Refusal is the default; held is a distinct disposable VM with no unlock.
set -euo pipefail
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU && $# == 3 ]] || exit 78
requested_plan="${MELANIA_LOCK_ROLE_VM_PLAN:-refusal}"
plan="$requested_plan"
unset MELANIA_QEMU_NATIVE_NEUTRAL_POSITIVE MELANIA_QEMU_NATIVE_NEUTRAL_DENIAL MELANIA_QEMU_NATIVE_PREPROMPT_PROOF MELANIA_QEMU_NATIVE_PREPROMPT_EXPECT_OFFSCREEN MELANIA_QEMU_NATIVE_BLACK_ROUNDTRIP MELANIA_QEMU_NATIVE_NEUTRAL_PROMPT_OPTICS
preprompt_env=()
if [[ "$requested_plan" == dual-held-preprompt || "$requested_plan" == dual-held-preprompt-offscreen || "$requested_plan" == dual-held-black-roundtrip || "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial ]]; then
  plan=dual-held
  preprompt_env=(MELANIA_QEMU_NATIVE_PREPROMPT_PROOF=YES_DISPOSABLE_QEMU)
  if [[ "$requested_plan" == dual-held-preprompt-offscreen ]]; then
    preprompt_env+=(MELANIA_QEMU_NATIVE_PREPROMPT_EXPECT_OFFSCREEN=YES_DISPOSABLE_QEMU)
  elif [[ "$requested_plan" == dual-held-black-roundtrip || "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial ]]; then
    preprompt_env+=(MELANIA_QEMU_NATIVE_BLACK_ROUNDTRIP=YES_DISPOSABLE_QEMU)
    if [[ "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial ]]; then
      preprompt_env+=(MELANIA_QEMU_NATIVE_NEUTRAL_PROMPT_OPTICS=YES_DISPOSABLE_QEMU)
      if [[ "$requested_plan" == dual-held-neutral-denial ]]; then
        preprompt_env+=(MELANIA_QEMU_NATIVE_NEUTRAL_DENIAL=YES_DISPOSABLE_QEMU)
      fi
    fi
  fi
fi
if [[ "$requested_plan" == dual-held-neutral-auth-restore-input ]]; then
  plan=dual-pam-replay-input
  preprompt_env=(MELANIA_QEMU_NATIVE_PREPROMPT_PROOF=YES_DISPOSABLE_QEMU
    MELANIA_QEMU_NATIVE_BLACK_ROUNDTRIP=YES_DISPOSABLE_QEMU
    MELANIA_QEMU_NATIVE_NEUTRAL_PROMPT_OPTICS=YES_DISPOSABLE_QEMU
    MELANIA_QEMU_NATIVE_NEUTRAL_POSITIVE=YES_DISPOSABLE_QEMU)
fi
[[ "$plan" == refusal || "$plan" == held || "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-held || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]] || exit 78
guest="$(realpath "$1")"
locker="$(realpath "$2")"
report="$(realpath "$3")"
root="$(cd "$(dirname "$0")" && pwd)"
[[ -x "$guest" && -x "$locker" && -d "$report" && ! -e "$report/serial.log" && ! -e "$report/host.log" ]] || exit 78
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
# The ordinary PAM lane also installs GCC and development headers in its
# throwaway guest. First-boot cloud-init grows root in this sparse overlay.
if [[ "$requested_plan" == dual-held-neutral-denial || "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  qemu-img resize guest.qcow2 +3G
fi
install -m 0555 "$guest" melania-native
install -m 0555 "$locker" lock-wire-client
cat > guest.sh <<'GUEST'
#!/bin/bash
set -euo pipefail
guest_plan="$(cat /mnt/lock-proof/plan)"
plan="$guest_plan"
if [[ "$guest_plan" == dual-held-neutral-auth-restore-input ]]; then
  plan=dual-pam-replay-input
fi
unset MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPROMPT_PROOF MELANIA_NATIVE_QEMU_ORDINARY_PROMPT_PREPARE MELANIA_NATIVE_QEMU_ORDINARY_BLACK_ROUNDTRIP MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS
if [[ "$plan" == dual-held-neutral-prompt || "$plan" == dual-held-neutral-denial ]]; then
  export MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS=YES_DISPOSABLE_QEMU
fi
if [[ "$plan" == dual-held-black-roundtrip || "$plan" == dual-held-neutral-prompt || "$plan" == dual-held-neutral-denial ]]; then
  export MELANIA_NATIVE_QEMU_ORDINARY_BLACK_ROUNDTRIP=YES_DISPOSABLE_QEMU
  export MELANIA_NATIVE_QEMU_ORDINARY_PROMPT_PREPARE=YES_DISPOSABLE_QEMU
fi
if [[ "$plan" == dual-held-preprompt-offscreen ]]; then
  export MELANIA_NATIVE_QEMU_ORDINARY_PROMPT_PREPARE=YES_DISPOSABLE_QEMU
fi
if [[ "$plan" == dual-held-preprompt || "$plan" == dual-held-preprompt-offscreen || "$plan" == dual-held-black-roundtrip || "$plan" == dual-held-neutral-prompt || "$plan" == dual-held-neutral-denial ]]; then
  plan=dual-held
  export MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPROMPT_PROOF=YES_DISPOSABLE_QEMU
fi
[[ "$plan" == refusal || "$plan" == held || "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-held || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]
exec > /dev/ttyS0 2>&1
code=1
stage=runtime_dir
client=''
server=''
forced_second=''
notes_pids=()
notes_births=()
notes_process_birth() {
  local raw
  local -a fields
  [[ "$1" =~ ^[1-9][0-9]*$ && -r "/proc/$1/stat" ]] || return 1
  raw="$(cat "/proc/$1/stat")" || return 1
  read -r -a fields <<< "${raw##*) }"
  [[ "${fields[0]:-}" =~ ^[RSDTtIW]$ && "${fields[19]:-}" =~ ^[1-9][0-9]*$ ]] || return 1
  printf '%s\n' "${fields[19]}"
}
dump_dual_notes_failure() {
  [[ "$plan" == dual-owned ]] || return 0
  local i birth file
  for i in 0 1; do
    birth="$(notes_process_birth "${notes_pids[i]:-0}" || true)"
    file="/run/melania-native-qemu/notes-$i.log"
    printf 'MELANIA_LOCK_ROLE_VM_DUAL_NOTES_CLIENT_DIAGNOSTIC=%d original_live=%s bytes=%s\n'       "$i" "$([[ -n "$birth" && "$birth" == "${notes_births[i]:-}" ]] && echo true || echo false)"       "$(if [[ -f "$file" && ! -L "$file" ]]; then wc -c < "$file"; else echo missing; fi)"
    if [[ -f "$file" && ! -L "$file" ]]; then
      head -c 2048 "$file" | sed "s/^/DUAL_NOTES_CLIENT_${i}_STDOUT: /"
    fi
    if [[ -f "${file%.log}.err" && ! -L "${file%.log}.err" ]]; then
      head -c 2048 "${file%.log}.err" | sed "s/^/DUAL_NOTES_CLIENT_${i}_STDERR: /"
    fi
  done
}
confirm_dual_notes_clients() {
  local i j file birth pending
  local exact='MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true'
  [[ "${#notes_pids[@]}" == 2 && "${#notes_births[@]}" == 2 && "${notes_pids[0]}" != "${notes_pids[1]}" ]] || return 1
  # Separate bounded check within the already-running protected hold. Never
  # inject while a client has only received server-side callback enqueue.
  for j in $(seq 1 24); do
    pending=false
    for i in 0 1; do
      birth="$(notes_process_birth "${notes_pids[i]}")" || return 1
      [[ "$birth" == "${notes_births[i]}" ]] || return 1
      file="/run/melania-native-qemu/notes-$i.log"
      [[ -f "$file" && ! -L "$file" &&
         -f "${file%.log}.err" && ! -L "${file%.log}.err" && ! -s "${file%.log}.err" ]] || return 1
      if [[ ! -s "$file" ]]; then
        pending=true
      elif ! cmp -s -- "$file" <(printf '%s\n' "$exact"); then
        return 1
      fi
    done
    [[ "$pending" == true ]] || return 0
    sleep .05
  done
  return 1
}
clear_failed_dual_detection() {
  # Do not withdraw a scanned-out or already protected head during failure.
  # In that case the disposable QEMU shutdown discards the override instead.
  if [[ -n "$forced_second" && "$(cat "${forced_second%/status}/enabled" 2>/dev/null)" == disabled ]]; then
    if printf '%s\n' detect > "$forced_second" && [[ "$(cat "$forced_second")" == disconnected ]]; then
      echo 'MELANIA_LOCK_ROLE_VM_DUAL_FAILED_DETECTION_RESET=true'
    else
      echo 'MELANIA_LOCK_ROLE_VM_DUAL_FAILED_DETECTION_RESET=false'
    fi
  fi
}
trap 'if [[ "$code" != 0 ]]; then dump_dual_notes_failure; fi; for pid in "$client" "$server" "${notes_pids[@]}"; do [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true; done; if [[ "$code" != 0 ]]; then
  clear_failed_dual_detection
  for f in /run/melania-native-qemu/{server,client}.log; do [[ ! -s "$f" ]] || tail -n 40 "$f"; done
  echo "MELANIA_LOCK_ROLE_VM_FAIL=$stage"
fi; systemctl --no-block poweroff' EXIT
if [[ "${MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS:-}" == YES_DISPOSABLE_QEMU ||
      "$guest_plan" == dual-held-neutral-auth-restore-input ]]; then
  stage=neutral_signed_provision
  apt_mode=--ordinary-lock-neutral-prompt-only
  if [[ "$guest_plan" == dual-held-neutral-denial ]]; then
    apt_mode=--ordinary-lock-neutral-denial-only
  elif [[ "$guest_plan" == dual-held-neutral-auth-restore-input ]]; then
    apt_mode=--ordinary-lock-neutral-auth-restore-input-only
  fi
  MELANIA_QEMU_FOCUSED_SIGNED_APT=YES_DISPOSABLE_QEMU bash \
    /mnt/lock-proof/qemu-focused-signed-apt.sh "$apt_mode"
  command -v seatd >/dev/null
  echo 'MELANIA_LOCK_ROLE_VM_NEUTRAL_SIGNED_PROVISION=true'
fi
install -d -m 0700 /run/melania-native-qemu
stage=drivers
modprobe virtio_console
modprobe virtio_gpu
stage=virtio_channel
for _ in $(seq 1 50); do
  [[ ! -c /dev/virtio-ports/org.melania.qemu.ordinary-lock-proof ]] || break
  sleep .1
done
[[ -c /dev/virtio-ports/org.melania.qemu.ordinary-lock-proof ]]
stage=virtio_drm_card
cards=()
for node in /sys/class/drm/card*; do
  name="${node##*/}"
  [[ "$name" =~ ^card[0-9]+$ && -c "/dev/dri/$name" ]] || continue
  for driver in "$node/device/driver" "$node/device"/virtio*/driver; do
    [[ -L "$driver" && "$(basename "$(readlink -f "$driver")")" == virtio_gpu ]] || continue
    cards+=("$name")
    break
  done
done
printf 'MELANIA_LOCK_ROLE_VM_VIRTIO_CARDS=%s\n' "${cards[*]}"
((${#cards[@]}==1))
if [[ "$plan" == dual-held || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  stage=virtual_secondary
  grep -Eq '(QEMU|Bochs)' /sys/class/dmi/id/{sys_vendor,product_name}
  first="/sys/class/drm/${cards[0]}-Virtual-1"
  second="/sys/class/drm/${cards[0]}-Virtual-2"
  [[ -w "$second/status" &&
     "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]]
  forced_second="$second/status"
  # QEMU creates the second connector but advertises only output zero with
  # this headless frontend. Force detection, not a mode or a framebuffer.
  printf '%s\n' on > "$forced_second"
  for _ in $(seq 1 20); do
    [[ "$(cat "$second/status")" == connected ]] && break
    sleep .1
  done
  [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]]
  grep -Fxq '1024x768' "$second/modes"
  echo 'MELANIA_LOCK_ROLE_VM_DUAL_VIRTUAL_HEAD_ARMED=connected-disabled'
fi
stage=seatd
systemctl start seatd
stage=dedicated_tty
chvt 1
[[ "$(cat /sys/class/tty/tty0/active)" == tty1 ]]
export XDG_RUNTIME_DIR=/run/melania-native-qemu
unset DISPLAY WAYLAND_DISPLAY
if [[ "$guest_plan" == dual-held-neutral-denial ]]; then
  stage=neutral_denial_account
  env MELANIA_QEMU_ORDINARY_LOCK_AUTH_GUEST=YES_DISPOSABLE_QEMU \
    python3 /mnt/lock-proof/qemu-ordinary-lock-account.py "${cards[0]}"
  exit 1
fi
if [[ "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  stage=ordinary_pam
  if [[ "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
    env MELANIA_QEMU_ORDINARY_LOCK_AUTH_GUEST=YES_DISPOSABLE_QEMU \
      python3 /mnt/lock-proof/qemu-ordinary-lock-account.py "${cards[0]}"
    exit 1
  fi
  exec env MELANIA_QEMU_ORDINARY_LOCK_AUTH_GUEST=YES_DISPOSABLE_QEMU \
    python3 /mnt/lock-proof/qemu-ordinary-lock-account.py "${cards[0]}"
fi
fifo="$XDG_RUNTIME_DIR/server.pipe"
target="$XDG_RUNTIME_DIR/socket-name"
log="$XDG_RUNTIME_DIR/server.log"
client_log="$XDG_RUNTIME_DIR/client.log"
stage=private_wayland_logs
mkfifo -m 0600 "$fifo"
tee "$log" < "$fifo" &
relay=$!
locker_mode=locker
if [[ "$plan" == held || "$plan" == dual-held || "$plan" == dual-owned ]]; then
  locker_mode=kms-locker-exit
  export MELANIA_QEMU_LOCK_WIRE_KMS=YES_QEMU_VM
  export MELANIA_NATIVE_QEMU_ORDINARY_LOCK_HELD=YES_DISPOSABLE_QEMU
  if [[ "$plan" == dual-held || "$plan" == dual-owned ]]; then
    export MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL=YES_DISPOSABLE_QEMU
  fi
fi
if [[ "$plan" == dual-owned ]]; then
  notes_target="$XDG_RUNTIME_DIR/notes-socket-name"
  for i in 0 1; do
    args=()
    [[ "$i" == 0 ]] || args+=(secondary-qemu-optics)
    cache="$XDG_RUNTIME_DIR/notes-cache-$i"
    install -d -m 0700 "$cache"
    XDG_CACHE_HOME="$cache" MELANIA_QEMU_ORDINARY_NOTES_APP=YES_DISPOSABLE_QEMU \
      /mnt/lock-proof/notes "$notes_target" "${args[@]}" \
      > "$XDG_RUNTIME_DIR/notes-$i.log" 2> "$XDG_RUNTIME_DIR/notes-$i.err" &
    notes_pids+=("$!")
    notes_births+=("$(notes_process_birth "${notes_pids[i]}")")
  done
  export MELANIA_NATIVE_QEMU_ORDINARY_DUAL_NOTES_PIDS="${notes_pids[0]},${notes_pids[1]}"
fi
MELANIA_QEMU_LOCK_WIRE=YES_QEMU_VM /mnt/lock-proof/lock-wire-client "$locker_mode" "$target" > "$client_log" 2>&1 &
client=$!
MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
MELANIA_NATIVE_QEMU_ORDINARY_LOCK=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_QEMU_ORDINARY_LOCK_OPTICS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_LOCK_WIRE_PROBE=YES_QEMU_VM \
MELANIA_NATIVE_TRUSTED_LOCK_PID="$client" \
timeout --signal=TERM --kill-after=3s 32s /mnt/lock-proof/melania-native \
  --experimental-wayland-seat < /dev/tty1 > "$fifo" 2>&1 &
server=$!
stage=wayland_socket
name=''
for _ in $(seq 1 180); do
  name="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$log" | head -n 1)"
  [[ -z "$name" ]] || break
  kill -0 "$server" 2>/dev/null || break
  sleep .05
done
[[ -n "$name" && -S "$XDG_RUNTIME_DIR/$name" ]]
stage=untrusted_registry
MELANIA_QEMU_LOCK_WIRE=YES_QEMU_VM WAYLAND_DISPLAY="$name" \
  timeout --signal=TERM --kill-after=2s 5s /mnt/lock-proof/lock-wire-client intruder
if [[ "$plan" == dual-owned ]]; then
  stage=dual_notes_before_lock
  (umask 077; printf '%s\n' "$name" > "$notes_target.tmp"; mv "$notes_target.tmp" "$notes_target")
  for i in 0 1; do
    for _ in $(seq 1 100); do
      grep -Fxq "MELANIA_NATIVE_ORDINARY_DUAL_NOTES_OWNED_SHM_READY=$i" "$log" && break
      kill -0 "${notes_pids[i]}"
      sleep .04
    done
    grep -Fxq "MELANIA_NATIVE_ORDINARY_DUAL_NOTES_OWNED_SHM_READY=$i" "$log"
  done
  stage=dual_notes_visible_before_lock
  for _ in $(seq 1 250); do
    grep -Eq '^MELANIA_NATIVE_ORDINARY_DUAL_NOTES_READY_FOR_LOCK_MS=[0-9]+$' "$log" && break
    kill -0 "$server"
    sleep .04
  done
  grep -Eq '^MELANIA_NATIVE_ORDINARY_DUAL_NOTES_READY_FOR_LOCK_MS=[0-9]+$' "$log"
fi
stage=trusted_role
(umask 077; printf '%s\n' "$name" > "$target.tmp"; mv "$target.tmp" "$target")
for _ in $(seq 1 220); do
  kill -0 "$client" 2>/dev/null || break
  sleep .05
done
if kill -0 "$client" 2>/dev/null || ! wait "$client"; then
  cat "$client_log"
  exit 1
fi
client=''
if [[ "$plan" == held || "$plan" == dual-held || "$plan" == dual-owned ]]; then
  stage=wait_for_host_to_quit_with_black_fb
  cat "$client_log"
  grep -Fxq 'MELANIA_NATIVE_LOCK_WIRE_CLIENT_ACK=true' "$client_log"
  grep -Fxq 'MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true' "$client_log"
  echo 'MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true'
  if [[ "$plan" == dual-owned ]]; then
    stage=dual_notes_exact_client_callbacks
    confirm_dual_notes_clients
    echo 'MELANIA_LOCK_ROLE_VM_DUAL_NOTES_LIVE_EXACT_CALLBACKS=2'
    stage=wait_for_host_to_quit_with_black_fb
  fi
  # The host owns the VM exit. Do not let a successful fixture restore
  # the console, kill the compositor or run a VT handoff before QMP quit.
  wait "$server"
  exit 1
fi
wait "$server"
server=''
wait "$relay"
cat "$client_log"
grep -Fxq 'MELANIA_NATIVE_LOCK_WIRE_CLIENT_ACK=true' "$client_log"
grep -Fxq 'MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true' "$client_log"
grep -Fxq 'MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_REFUSES_LOCKED=true' "$log"
echo 'MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0'
code=0
GUEST
printf '%s\n' "$requested_plan" > plan
payload=(melania-native lock-wire-client guest.sh plan)
if [[ "$plan" == restore || "$plan" == restore-input || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  protocol="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
  wayland-scanner client-header "$protocol" xdg-shell-client-protocol.h
  wayland-scanner private-code "$protocol" xdg-shell-protocol.c
  cc -std=c17 -Wall -Wextra -Werror -I. $(pkg-config --cflags cairo wayland-client) \
    "$root/qemu-ordinary-lock-notes.c" xdg-shell-protocol.c \
    $(pkg-config --libs cairo wayland-client) -o notes
  payload+=(notes)
fi
if [[ "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  cp "$root/qemu-ordinary-lock-account.py" "$root/../melania-native/auth/pam-verifier.c" .
  payload+=(qemu-ordinary-lock-account.py pam-verifier.c)
fi
if [[ "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial ||
      "$requested_plan" == dual-held-neutral-auth-restore-input ]]; then
  install -m 0444 "$root/qemu-focused-signed-apt.sh" qemu-focused-signed-apt.sh
  payload+=(qemu-focused-signed-apt.sh)
fi
if [[ "$requested_plan" == dual-held-neutral-denial ]]; then
  cp "$root/qemu-ordinary-lock-account.py" "$root/qemu-ordinary-lock-pam-rejection.c" \
    "$root/../melania-native/auth/pam-verifier.c" .
  payload+=(qemu-ordinary-lock-account.py qemu-ordinary-lock-pam-rejection.c pam-verifier.c)
fi
genisoimage -quiet -r -V MELANIALOCK -o probe.iso "${payload[@]}"
if [[ "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial ||
      "$requested_plan" == dual-held-neutral-auth-restore-input ]]; then
  # The guest uses the reviewed verified-archive bootstrap before touching
  # DRM/Wayland, instead of cloud-init's mutable-index package transaction.
  cat > user-data <<'SEED'
#cloud-config
package_update: false
package_upgrade: false
SEED
else
  cat > user-data <<'SEED'
#cloud-config
package_update: true
package_upgrade: false
packages:
  - seatd
  - libinput10
  - libdrm2
  - libgbm1
  - libegl1
  - libgles2
  - libgl1-mesa-dri
  - libxkbcommon0
  - libwayland-client0
  - libwayland-server0
SEED
fi
if [[ "$requested_plan" != dual-held-neutral-auth-restore-input ]] && [[ "$plan" == auth || "$plan" == restore || "$plan" == restore-input || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  cat >> user-data <<'SEED'
  - acl
  - gcc
  - libc6-dev
  - libpam0g-dev
SEED
fi
if [[ "$requested_plan" != dual-held-neutral-auth-restore-input ]] && [[ "$plan" == restore || "$plan" == restore-input || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  cat >> user-data <<'SEED'
  - libcairo2
  - fonts-dejavu-core
SEED
fi
cat >> user-data <<'SEED'
runcmd:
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
gpu=(-device "virtio-vga,id=lockgpu")
observer="$root/observe-qemu-native-lock-role-optics.py"
if [[ "$plan" == dual-held || "$plan" == dual-owned || "$plan" == dual-pam || "$plan" == dual-pam-replay || "$plan" == dual-pam-replay-fault || "$plan" == dual-pam-replay-input ]]; then
  # Match the verified two-scanout S3 machine; do not add a legacy VGA wrapper.
  gpu=(-vga none -device "virtio-gpu-pci,id=lockgpu,max_outputs=2")
  printf '%s\n' 'MELANIA_LOCK_ROLE_VM_HOST_DUAL_GPU=virtio-gpu-pci,max_outputs=2,-vga-none'
  observer="$root/observe-qemu-native-lock-dual.py"
fi
timeout --signal=TERM --kill-after=5s 900s qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 1536 -display none \
  -netdev user,id=bootdhcp -device virtio-net-pci,netdev=bootdhcp,mac=52:54:00:12:34:56 \
  -monitor none -no-reboot -serial "file:$report/serial.log" \
  "${gpu[@]}" -qmp "unix:$work/optics.qmp,server=on,wait=off" \
  -device qemu-xhci,id=lockusb -device usb-kbd,bus=lockusb.0 -device usb-tablet,bus=lockusb.0 \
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
if ! env MELANIA_LOCK_ROLE_VM_PLAN="$plan" "${preprompt_env[@]}" python3 "$observer" "$work/optics.qmp" "$work/lock.sock" "$report/serial.log" "$report" > "$report/host.log" 2>&1; then
  cat "$report/host.log"
  tail -n 150 "$report/serial.log"
  exit 1
fi
wait "$vm"
vm=''
cat "$report/host.log"
if [[ "$requested_plan" == dual-held-preprompt || "$requested_plan" == dual-held-preprompt-offscreen || "$requested_plan" == dual-held-black-roundtrip || "$requested_plan" == dual-held-neutral-prompt || "$requested_plan" == dual-held-neutral-denial || "$requested_plan" == dual-held-neutral-auth-restore-input ]]; then
  printf '%s\n' 'MELANIA_LOCK_ROLE_VM_HOST_PREPROMPT_QEMU_EXIT=0' | tee -a "$report/host.log"
fi
