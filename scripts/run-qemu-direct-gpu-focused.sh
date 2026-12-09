#!/usr/bin/env bash
# Focused, actual native GPU acceptance on a disposable isolated QEMU VM.
# This is not a replacement for the full native KMS/Wayland regression suite.
set -euo pipefail
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] ||
  { echo 'Explicit disposable QEMU opt-in required' >&2; exit 78; }
egl_duplicate=no
case "${MELANIA_QEMU_FOCUSED_MODE:-direct}" in
  direct)
    guest_arg=--direct-gpu-only
    vm_timeout=850
    proof=MELANIA_QEMU_DIRECT_CLIENT_GPU_TO_GBM_KMS_12_FRAMES_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DIRECT_GPU_PASS=true ;;
  retained)
    guest_arg=--retained-gpu-only
    # Includes 12-frame retained, 48-client persistent and 48-client mixed
    # sessions; the old 850s expired after all 52 persistent KMS ACKs.
    vm_timeout=1200
    proof=MELANIA_QEMU_RETAINED_FOUR_WINDOW_GPU_KMS_12_FRAMES_PASS=true
    focused=MELANIA_QEMU_FOCUSED_RETAINED_GPU_PASS=true ;;
  persistent-shm-resize)
    guest_arg=--persistent-shm-resize-only
    vm_timeout=850
    proof=MELANIA_QEMU_FOCUSED_PERSISTENT_SHM_RESIZE_PASS=true
    focused=$proof ;;
  persistent-dma-resize)
    guest_arg=--persistent-dma-resize-only
    vm_timeout=850
    proof=MELANIA_QEMU_FOCUSED_PERSISTENT_DMA_RESIZE_PASS=true
    focused=$proof ;;
  native-xwayland-clipboard)
    guest_arg=--native-xwayland-clipboard-only
    vm_timeout=1000
    proof=MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_CLIPBOARD_PASS=true
    focused=$proof ;;
  native-xwayland-multihead)
    guest_arg=--native-xwayland-multihead
    vm_timeout=1000
    proof=MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_MULTIHEAD_PASS=true
    focused=$proof ;;
  native-xwayland-mixed)
    guest_arg=--native-xwayland-mixed
    vm_timeout=1000
    proof=MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_MIXED_PASS=true
    focused=$proof ;;
  prepared-vt)
    guest_arg=--prepared-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_PREPARED_VT_SHM_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_PREPARED_VT_PASS=true ;;
  idle-vt)
    guest_arg=--idle-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_IDLE_VT_SHM_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_IDLE_VT_PASS=true ;;
  direct-shm-idle-vt)
    guest_arg=--direct-shm-idle-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_DIRECT_SHM_IDLE_VT_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DIRECT_SHM_IDLE_VT_PASS=true ;;
  direct-shm-only)
    guest_arg=--direct-shm-only
    # Provisioning plus standalone Timeout/Keep each waits a real 50s
    # display deadline; keep the outer VM budget separate from that policy.
    vm_timeout=1200
    proof=MELANIA_QEMU_FOCUSED_DIRECT_SHM_ONLY_PASS=true
    focused=MELANIA_QEMU_FOCUSED_MODE_PREVIEW_PASS=true ;;
  bound-absolute)
    guest_arg=--bound-absolute-only
    vm_timeout=1000
    proof=MELANIA_QEMU_BOUND_ABSOLUTE_LOGICAL_COORDS=true
    focused=MELANIA_QEMU_FOCUSED_BOUND_ABSOLUTE_PASS=true ;;
  direct-shm-fractional)
    guest_arg=--direct-shm-fractional
    vm_timeout=850
    proof=MELANIA_QEMU_FOCUSED_DIRECT_SHM_ONLY_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DIRECT_SHM_FRACTIONAL_PASS=true ;;
  direct-shm-alt-boot)
    guest_arg=--direct-shm-alt-boot
    vm_timeout=850
    proof=MELANIA_QEMU_FOCUSED_DIRECT_SHM_ONLY_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DIRECT_SHM_ALT_BOOT_PASS=1024x768 ;;
  gbm-shm-idle-vt)
    guest_arg=--gbm-shm-idle-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_GBM_SHM_IDLE_VT_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_GBM_SHM_IDLE_VT_PASS=true ;;
  dual-idle-vt)
    guest_arg=--dual-idle-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_DUAL_IDLE_VT_SHM_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DUAL_IDLE_VT_PASS=true ;;
  gtk-display|gtk-display-secondary|gtk-display-late|gtk-display-idle|gtk-display-rearm|gtk-display-repeat|gtk-display-keep-followup|gtk-display-half-turn|gtk-display-half-turn-keep|gtk-display-half-turn-mixed-keep|gtk-display-half-turn-expiry|gtk-display-portrait-keep|gtk-display-portrait-expiry)
    guest_arg=--gtk-display-only
    gtk_side=primary
    gtk_angle=180
    if [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-secondary ]]; then
      guest_arg=--gtk-display-secondary-only
      gtk_side=secondary
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-late ]]; then
      guest_arg=--gtk-display-late-only
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-idle ]]; then
      guest_arg=--gtk-display-idle-only
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-rearm ]]; then
      guest_arg=--gtk-display-rearm-only
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-repeat ]]; then
      guest_arg=--gtk-display-repeat-only
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-keep-followup ]]; then
      guest_arg=--gtk-display-keep-followup-only
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-half-turn ]]; then
      guest_arg=--gtk-display-half-turn-only
      gtk_side=half-turn
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-half-turn-keep ]]; then
      guest_arg=--gtk-display-half-turn-keep-only
      gtk_side=half-turn
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-half-turn-mixed-keep ]]; then
      guest_arg=--gtk-display-half-turn-mixed-keep-only
      gtk_side=half-turn
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-half-turn-expiry ]]; then
      guest_arg=--gtk-display-half-turn-expiry-only
      gtk_side=half-turn
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-portrait-keep ]]; then
      guest_arg=--gtk-display-half-turn-portrait-keep-only
      gtk_side=half-turn
      gtk_angle=90
    elif [[ "${MELANIA_QEMU_FOCUSED_MODE:-}" == gtk-display-portrait-expiry ]]; then
      guest_arg=--gtk-display-half-turn-portrait-expiry-only
      gtk_side=half-turn
      gtk_angle=270
    fi
    vm_timeout=1200
    if [[ "$guest_arg" == --gtk-display-idle-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_DISPLAY_IDLE_PASS=true
    elif [[ "$guest_arg" == --gtk-display-rearm-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARM_PASS=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_HALF_TURN_VISIBLE_AND_REVERTED=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-keep-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_HALF_TURN_VISIBLE_AND_KEPT=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-mixed-keep-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_MIXED_HALF_TURN_KEPT=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-expiry-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_HALF_TURN_VISIBLE_AND_EXPIRED=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-portrait-keep-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_LIVE_PORTRAIT_90_KEPT=true
    elif [[ "$guest_arg" == --gtk-display-half-turn-portrait-expiry-only ]]; then
      proof=MELANIA_QEMU_GTK_NATIVE_LIVE_PORTRAIT_270_EXPIRED=true
    else
      proof=MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEARDOWN_CRTCS=2
    fi
    focused=MELANIA_QEMU_GTK_NATIVE_DISPLAY_PASS=true ;;
  preview-hot-unplug)
    guest_arg=--preview-hot-unplug-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_UNPLUG_FAIL_CLOSED_PASS=true
    focused=$proof ;;
  preview-survivor)
    guest_arg=--preview-survivor-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_SURVIVOR_CONTINUED_PASS=true
    focused=$proof ;;
  preview-survivor-mixed)
    guest_arg=--preview-survivor-mixed-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_SURVIVOR_MIXED_DPI_PASS=true
    focused=$proof ;;
  standalone-egl-recovery|standalone-egl-duplicate)
    guest_arg=--standalone-egl-recovery-only
    # Noble package configuration alone exceeded the original boot budget.
    # This outer QEMU timeout does not change any in-guest KMS/capture deadline.
    vm_timeout=1400
    proof=MELANIA_QEMU_STANDALONE_EGL_RECOVERY_KMS_AND_CALLBACKS_PASS=true
    if [[ "${MELANIA_QEMU_FOCUSED_MODE}" == standalone-egl-duplicate ]]; then
      egl_duplicate=YES_DISPOSABLE_QEMU
      proof=MELANIA_QEMU_STANDALONE_EGL_DUPLICATE_FAIL_CLOSED_PASS=true
    fi
    focused=$proof ;;
  dual-output)
    guest_arg=--dual-output-only
    # Host budget includes cloud provisioning, three separate preview
    # decisions and the pointer/mixed-DPI trials. Keep also sends new
    # frames after the real 50-second guest deadline. This does not
    # extend any compositor deadline or change the preview timeout.
    vm_timeout=1200
    proof=MELANIA_NATIVE_MULTI_OUTPUT_QEMU_REACQUIRE_PASS=true
    focused=MELANIA_QEMU_FOCUSED_DUAL_OUTPUT_PASS=true ;;
  pending-vt)
    guest_arg=--pending-vt-only
    vm_timeout=850
    proof=MELANIA_QEMU_PENDING_VT_SHM_ROUNDTRIP_PASS=true
    focused=MELANIA_QEMU_FOCUSED_PENDING_VT_PASS=true ;;
  *) echo 'Unknown focused GPU mode' >&2; exit 78 ;;
esac
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
native="$root/target/debug/melania-native"
client="$root/target/debug/qemu-continuous-client"
[[ -x "$native" && -x "$client" ]] || { echo 'Build real native server/client first' >&2; exit 78; }
payload=("melania-native=$native" "melania-continuous-client=$client")
if [[ "$guest_arg" == --prepared-vt-only || "$guest_arg" == --idle-vt-only || "$guest_arg" == --pending-vt-only || "$guest_arg" == --dual-idle-vt-only || "$guest_arg" == --gbm-shm-idle-vt-only || "$guest_arg" == --direct-shm-idle-vt-only ]]; then
  payload+=("melania-vt-guest.py=$root/scripts/melania-vt-guest.py")
fi
if [[ "$guest_arg" == --standalone-egl-recovery-only || "$guest_arg" == --preview-hot-unplug-only || "$guest_arg" == --preview-survivor-only || "$guest_arg" == --preview-survivor-mixed-only || "$guest_arg" == --dual-idle-vt-only || "$guest_arg" == --gbm-shm-idle-vt-only || "$guest_arg" == --direct-shm-only || "$guest_arg" == --direct-shm-idle-vt-only || "$guest_arg" == --direct-shm-alt-boot || "$guest_arg" == --direct-shm-fractional || "$guest_arg" == --bound-absolute-only || "$guest_arg" == --dual-output-only || ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) ]]; then
  two_client="$root/target/debug/qemu-continuous-two-windows"
  [[ -x "$two_client" ]] || { echo 'Build the real two-toplevel Wayland client first' >&2; exit 78; }
  payload+=("melania-two-continuous-client=$two_client")
fi
if [[ "$guest_arg" == --persistent-shm-resize-only || "$guest_arg" == --persistent-dma-resize-only ]]; then
  resize_client="$root/target/debug/qemu-authenticated-resize-client"
  [[ -x "$resize_client" ]] || { echo 'Build authenticated resize client first' >&2; exit 78; }
  payload+=("melania-auth-resize-client=$resize_client")
fi
extra_packages=''
guest_gdb='  - gdb'
if [[ "$guest_arg" == --standalone-egl-recovery-only ]]; then guest_gdb=''; fi
if [[ "$guest_arg" == --native-xwayland-clipboard-only || "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  gtk_clipboard="$root/target/debug/melania-qemu-clipboard-gtk"
  [[ -x "$gtk_clipboard" ]] || { echo 'Build the real GTK clipboard client first' >&2; exit 78; }
  payload+=("melania-clipboard-gtk=$gtk_clipboard")
  extra_packages=$'  - xwayland\n  - libgtk-4-1'
fi
if [[ ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) ]]; then
  gtk_display="$root/target/debug/melania-gtk-display-fixture"
  [[ -x "$gtk_display" ]] || { echo 'Build the real GTK Settings test harness first' >&2; exit 78; }
  payload+=("melania-gtk-display-fixture=$gtk_display")
  extra_packages=$'  - libgtk-4-1\n  - xvfb\n  - xauth'
fi
report="${MELANIA_QEMU_NATIVE_REPORT_DIR:-$root/reports/qemu-direct-gpu}"
mkdir -p "$report"
report="$(realpath "$report")"
work="$(mktemp -d -t melania-direct-gpu-XXXXXXXX)"
trap 'rm -rf "$work"' EXIT
cd "$work"
base=https://cloud-images.ubuntu.com/noble/current
image=noble-server-cloudimg-amd64.img
curl --fail --location --retry 3 --connect-timeout 25 --max-time 420 -o "$image" "$base/$image"
curl --fail --location --retry 3 --connect-timeout 25 --max-time 60 -o SHA256SUMS "$base/SHA256SUMS"
grep -E "[[:space:]\\*]${image//./\\.}$" SHA256SUMS > verify.sha256
sha256sum -c verify.sha256
qemu-img create -q -f qcow2 -F qcow2 -b "$work/$image" overlay.qcow2
# Only the disposable guest overlay grows, not the verified base image.
qemu-img resize -q overlay.qcow2 +4G
genisoimage -quiet -R -J -V MELANIA_BIN -o payload.iso -graft-points \
  "${payload[@]}"
printf '%s\n' 'instance-id: melania-direct-gpu-focused' 'local-hostname: melania-native-qemu' > meta-data
encoded="$(base64 -w0 "$root/scripts/melania-qemu-native-guest.sh")"
guest_setup=''
guest_launch="MELANIA_QEMU_DIRECT_GDB=YES_QEMU_VM bash /usr/local/sbin/melania-qemu-native-guest.sh $guest_arg"
if [[ "$guest_arg" == --standalone-egl-recovery-only ]]; then
  # The device flag adds a second connector, not a connected display.
  # Use the same disposable, inactive Virtual-2 preparation as the
  # other dual-output scenarios, before Melania takes its DRM lease.
  cat > egl-topology.sh <<'GUEST_TOPOLOGY'
#!/bin/bash
set -euo pipefail
fail() { printf 'MELANIA_QEMU_NATIVE_FAIL=egl_fixture_%s\n' "$*"; exit 1; }
first=/sys/class/drm/card0-Virtual-1
second=/sys/class/drm/card0-Virtual-2
dmi="$(cat /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name)"
[[ "$EUID" == 0 && ( "$dmi" == *QEMU* || "$dmi" == *Bochs* || "$dmi" == *KVM* ) &&
   -c /dev/virtio-ports/org.melania.qemu.egl-recovery ]] || fail unexpected_guest
virtio=0
for link in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
  if [[ -L "$link" && "$(basename "$(readlink -f "$link")")" == virtio_gpu ]]; then virtio=1; fi
done
[[ "$virtio" == 1 && -w "$second/status" && "$(cat "$first/status")" == connected &&
   "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == disconnected &&
   "$(cat "$second/enabled")" == disabled ]] || fail unexpected_single_head
trap 'printf "%s\n" detect > "$second/status" || true' EXIT
printf '%s\n' on > "$second/status" || fail connect
for _ in $(seq 1 50); do
  [[ "$(cat "$second/status")" == connected ]] && break
  sleep .1
done
[[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == connected &&
   "$(cat "$second/enabled")" == disabled ]] || fail second_head_not_connected_unused
echo MELANIA_QEMU_EGL_FIXTURE_SECOND_HEAD_CONNECTED_UNUSED=true
code=0
[[ "${1:-}" == no || "${1:-}" == YES_DISPOSABLE_QEMU ]] || fail unexpected_egl_mode
MELANIA_QEMU_EGL_DUPLICATE="$1" bash /usr/local/sbin/melania-qemu-native-guest.sh --standalone-egl-recovery-only || code=$?
# The KMS worker, not this setup script, must release its CRTC.
[[ "$(cat "$second/enabled")" == disabled ]] || fail second_head_crtc_not_released
printf '%s\n' detect > "$second/status" || fail unforce
for _ in $(seq 1 50); do
  [[ "$(cat "$second/status")" == disconnected ]] && break
  sleep .1
done
[[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
   "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
  fail original_console_topology_not_restored
trap - EXIT
echo MELANIA_QEMU_EGL_FIXTURE_RESTORED_SINGLE_HEAD=true
exit "$code"
GUEST_TOPOLOGY
  bash -n egl-topology.sh
  guest_setup="  - path: /usr/local/sbin/melania-qemu-egl-topology.sh
    permissions: '0700'
    encoding: b64
    content: $(base64 -w0 egl-topology.sh)"
  guest_launch="bash /usr/local/sbin/melania-qemu-egl-topology.sh $egl_duplicate"
fi
cat > user-data <<EOF
#cloud-config
growpart:
  mode: auto
  devices: ["/"]
resize_rootfs: true
ssh_pwauth: false
disable_root: false
packages:
  - seatd
  - libseat1
  - libinput10
  - libudev1
  - libdrm2
  - libgbm1
  - libegl1
  - libgles2
  - libxkbcommon0
  - libwayland-client0
  - libwayland-server0
  - libdisplay-info1
$guest_gdb
$extra_packages
write_files:
  - path: /usr/local/sbin/melania-qemu-native-guest.sh
    permissions: '0700'
    encoding: b64
    content: $encoded
$guest_setup
runcmd:
  - [ bash, -c, 'modprobe virtio_gpu 2>/dev/null || true; $guest_launch > /dev/ttyS0 2>&1; code=\$?; echo "MELANIA_QEMU_NATIVE_GUEST_EXIT=\$code" > /dev/ttyS0; sync; poweroff -f' ]
EOF
cloud-localds seed.iso user-data meta-data
serial="$report/serial.log"
: > "$serial"
drag_pid=''
observer_log="$report/qmp-retained-drag.log"
if [[ "$guest_arg" == --retained-gpu-only ]]; then
  python3 "$root/scripts/inject-qemu-retained-gpu-drag.py" --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --persistent-shm-resize-only || "$guest_arg" == --persistent-dma-resize-only ]]; then
  transport=shm
  [[ "$guest_arg" != --persistent-dma-resize-only ]] || transport=dmabuf
  observer_log="$report/qmp-persistent-${transport}-resize.log"
  python3 "$root/scripts/inject-qemu-authenticated-resize.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" \
    --output "$report/persistent-${transport}-resize.ppm" --persistent-transport "$transport" \
    --ready-marker 'MELANIA_NATIVE_AUTH_RESIZE_FRAME1_ACK=true' \
    --grant-marker 'MELANIA_NATIVE_GPU_XDG_RESIZE_GRANTED=1' \
    --start 200,160 --end 160,130 --geometry 120,90,400,254 --new-pixel 135,105 \
    > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --bound-absolute-only ]]; then
  observer_log="$report/qmp-native-bound-absolute.log"
  python3 "$root/scripts/inject-qemu-native-bound-absolute.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --direct-shm-fractional ]]; then
  observer_log="$report/qmp-fractional-pointer.log"
  python3 "$root/scripts/inject-qemu-fractional-pointer.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --standalone-egl-recovery-only ]]; then
  observer_log="$report/qmp-standalone-egl-recovery.log"
  egl_observer_args=()
  if [[ "$egl_duplicate" == YES_DISPOSABLE_QEMU ]]; then egl_observer_args+=(--duplicate); fi
  python3 "$root/scripts/check-qemu-standalone-egl-recovery.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" \
    --barrier "$work/egl-recovery.sock" --report "$report" "${egl_observer_args[@]}" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --dual-output-only ]]; then
  observer_log="$report/qmp-native-multihead-pointer.log"
  python3 "$root/scripts/inject-qemu-native-multihead-pointer.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  observer_log="$report/qmp-native-xwayland-multihead.log"
  observer_flags=()
  if [[ "$guest_arg" == --native-xwayland-mixed ]]; then observer_flags+=(--mixed-scale); fi
  python3 "$root/scripts/inject-qemu-native-xwayland-multihead.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" \
    --output "$report/native-xwayland-multihead.ppm" "${observer_flags[@]}" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --native-xwayland-clipboard-only ]]; then
  observer_log="$report/qmp-native-xwayland-clipboard.log"
  python3 "$root/scripts/inject-qemu-native-xwayland.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$vm_timeout" \
    --output "$report/native-xwayland-both.ppm" > "$observer_log" 2>&1 &
  drag_pid=$!
fi
display_device=(-vga virtio)
if [[ "$guest_arg" == --direct-shm-alt-boot ]]; then
  display_device=(-vga none -device virtio-vga,xres=1024,yres=768)
elif [[ "$guest_arg" == --standalone-egl-recovery-only || "$guest_arg" == --preview-hot-unplug-only || "$guest_arg" == --preview-survivor-only || "$guest_arg" == --preview-survivor-mixed-only || "$guest_arg" == --dual-output-only || "$guest_arg" == --bound-absolute-only || ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) || "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  display_device=(-vga none -device virtio-vga,id=melania-display,max_outputs=2)
fi
egl_recovery_device=()
if [[ "$guest_arg" == --standalone-egl-recovery-only ]]; then
  egl_recovery_device=(-device virtio-serial-pci,id=egl-recovery-bus
    -chardev "socket,id=egl-recovery,path=$work/egl-recovery.sock,server=on,wait=off"
    -device virtserialport,bus=egl-recovery-bus.0,chardev=egl-recovery,name=org.melania.qemu.egl-recovery)
fi
set +e
timeout --signal=TERM --kill-after=10s "${vm_timeout}s" \
  qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -display none "${display_device[@]}" -serial "file:$serial" -monitor none -no-reboot \
  -qmp "unix:$work/melania-qmp.sock,server=on,wait=off" \
  "${egl_recovery_device[@]}" \
  -device qemu-xhci,id=melania-usb \
  -device usb-kbd,bus=melania-usb.0 -device usb-tablet,bus=melania-usb.0 \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0
status=$?
drag_status=0
if [[ -n "$drag_pid" ]]; then wait "$drag_pid"; drag_status=$?; fi
set -e
if [[ "$drag_status" != 0 ]]; then cat "$observer_log" "$serial"; exit 1; fi
if [[ "$guest_arg" == --standalone-egl-recovery-only ]]; then
  if [[ "$egl_duplicate" == YES_DISPOSABLE_QEMU ]]; then
    grep -Fqx 'MELANIA_QEMU_STANDALONE_EGL_DUPLICATE_QMP_PASS=true' "$observer_log"
  else
  grep -Fqx 'MELANIA_QEMU_STANDALONE_EGL_RECOVERY_QMP_PASS=true' "$observer_log"
  fi
fi
if [[ "$guest_arg" == --dual-output-only ]]; then
  grep -Fqx 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_QMP_NO_CLICK_PASS=true' "$observer_log"
fi
cat "$serial"
# Preserve raw serial evidence; ttyS0 emits CRLF.
normalized="$report/serial.normalized.log"
sed 's/\r$//' "$serial" > "$normalized"
if [[ "$status" != 0 ]]; then
  echo "Focused real GPU diagnostic: QEMU exit $status" >&2
  exit 1
fi
for marker in 'MELANIA_QEMU_NATIVE_GUEST_EXIT=0' "$proof" "$focused"; do
  if ! grep -qxF "$marker" "$normalized"; then
    echo "Focused real GPU diagnostic: missing exact marker $marker" >&2
    exit 1
  fi
done
if [[ "$guest_arg" == --dual-output-only ]]; then
  for angle in 90 270; do
    grep -Fxq "MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_PORTRAIT_${angle}_VISIBLE_PASS=true" "$normalized"
  done
fi
if [[ ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) ]]; then
  if [[ "$guest_arg" == --gtk-display-half-turn-portrait-keep-only ]]; then
    grep -Fxq 'MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=270 before_frame=5' "$normalized"
    grep -Fxq 'MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=270 before_frame=11' "$normalized"
  elif [[ "$guest_arg" == --gtk-display-half-turn-portrait-expiry-only ]]; then
    grep -Fxq 'MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=90 before_frame=5' "$normalized"
    grep -Fxq 'MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=0 before_frame=11' "$normalized"
  fi
  if [[ "$guest_arg" == --gtk-display-idle-only ]]; then
    grep -Fq 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_IDLE_OBSERVED=true' "$normalized"
    grep -Fxq 'MELANIA_QEMU_NATIVE_DISPLAY_IDLE_UNCHANGED_AFTER_12=true' "$normalized"
  elif [[ "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-half-turn-only || "$guest_arg" == --gtk-display-half-turn-expiry-only ||
          "$guest_arg" == --gtk-display-half-turn-portrait-expiry-only ]]; then
    if [[ "$gtk_side" == half-turn ]]; then
      grep -Fxq "$proof" "$normalized"
      grep -Fxq "MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=$gtk_angle before_frame=5" "$normalized"
      grep -Fxq 'MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=0 before_frame=11' "$normalized"
    fi
    grep -Fq 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARMED=true' "$normalized"
    grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=4' "$normalized"
    grep -Fxq 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=restored right_x=1280 before_frame=11' "$normalized"
  else
  if [[ "$guest_arg" == --gtk-display-repeat-only ]]; then
    grep -Fxq 'MELANIA_QEMU_GTK_NATIVE_REPEAT_SEQUENCE_PASS=true' "$normalized"
    grep -Fxq 'MELANIA_QEMU_XDG_REPEATED_PREVIEW_SAME_PROXIES=true' "$normalized"
  elif [[ "$guest_arg" == --gtk-display-keep-followup-only ]]; then
    grep -Fxq 'MELANIA_QEMU_GTK_NATIVE_KEEP_FOLLOWUP_SEQUENCE_PASS=true' "$normalized"
    grep -Fxq 'MELANIA_QEMU_XDG_KEEP_FOLLOWUP_SAME_PROXIES_BEFORE_FRAME=11' "$normalized"
  fi
  grep -Fq 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_TRY=true' "$normalized"
  grep -Fq 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP=true' "$normalized"
  grep -Fxq "MELANIA_QEMU_GTK_NATIVE_DISPLAY_HEAD_PASS=$gtk_side" "$normalized"
  if [[ "$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only ||
        "$guest_arg" == --gtk-display-late-only ]]; then
    grep -Fxq 'MELANIA_QEMU_GTK_NATIVE_BOUNDARY_PREVIEW_PASS=true' "$normalized"
    grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=4' "$normalized"
  fi
  if [[ "$gtk_side" == secondary ]]; then
    grep -Fxq 'MELANIA_QEMU_XDG_SECONDARY_ONLY_KEEP_SAME_PROXIES=true' "$normalized"
  elif [[ "$gtk_side" == half-turn ]]; then
    grep -Fxq "$proof" "$normalized"
    grep -Fxq "MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=$gtk_angle before_frame=5" "$normalized"
    grep -Fxq "MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=$gtk_angle before_frame=11" "$normalized"
  fi
  grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=11' "$normalized"
  grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=12' "$normalized"
  fi
fi
if [[ "$guest_arg" == --bound-absolute-only ]]; then
  grep -qxF 'MELANIA_QEMU_BOUND_ABSOLUTE_QMP_PROJECTION_PASS=true' "$observer_log"
  grep -qxF 'MELANIA_NATIVE_BOUND_ABSOLUTE_DEVICE=Virtual-2' "$normalized"
  grep -qE '^MELANIA_NATIVE_BOUND_ABSOLUTE_BUTTON code=272 pressed=true named=true eligible=true accepted=true ' "$normalized"
  grep -qE '^MELANIA_NATIVE_BOUND_ABSOLUTE_BUTTON code=272 pressed=false named=true eligible=true accepted=true ' "$normalized"
  grep -qxF 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_PORTRAIT_270_VISIBLE_PASS=true' "$normalized"
fi
if [[ "$guest_arg" == --direct-shm-fractional ]]; then
  grep -qxF 'MELANIA_QEMU_FRACTIONAL_QMP_POINTER_NO_CLICK=true' "$observer_log"
  grep -qxF 'MELANIA_QEMU_FRACTIONAL_SHM_POINTER_LOGICAL_COORDS=true' "$normalized"
fi
if [[ "$guest_arg" == --direct-shm-only ]]; then
  grep -qxF 'MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2' "$normalized"
  grep -qxE 'MELANIA_NATIVE_RETAINED_MODE_RENDERED_WHILE_ACTIVE fb=[1-9][0-9]* front=[1-9][0-9]*' "$normalized"
  grep -qxE 'MELANIA_NATIVE_RETAINED_MODE_CONTINUED=1024x768 fb=[1-9][0-9]* vblank=[0-9]+' "$normalized"
  grep -qxF 'MELANIA_QEMU_WL_OUTPUT_CANDIDATE_CLIENT_COMMIT=true' "$normalized"
  grep -qxF 'MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_PIXELS_MATCH=true' "$normalized"
  grep -qxE 'MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb=[1-9][0-9]* vblank=[0-9]+' "$normalized"
  grep -qxF 'MELANIA_QEMU_CANDIDATE_CALLBACK_WHILE_CURRENT=true' "$normalized"
  grep -qxF 'MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true' "$normalized"
  grep -qxF 'MELANIA_NATIVE_RETAINED_MODE_ROUNDTRIP_PASS=true' "$normalized"
  grep -qxF 'MELANIA_NATIVE_WAYLAND_RETAINED_MODE_RECEIPT=true' "$normalized"
  grep -qxE 'MELANIA_QEMU_WL_OUTPUT_LIVE_CANDIDATE=1024x768 refresh_millihz=[1-9][0-9]*' "$normalized"
  grep -qxE 'MELANIA_QEMU_WL_OUTPUT_LIVE_RESTORED=1280x800 refresh_millihz=[1-9][0-9]*' "$normalized"
  grep -Eq '^MELANIA_QEMU_DIRECT_SHM_WL_OUTPUT_DRM_REFRESH_MATCH=[1-9][0-9]*$' "$normalized"
  grep -qxF 'MELANIA_QEMU_FOCUSED_MODE_PREVIEW_CHOICES_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_MODE_PREVIEW_IPC_CHOICE=KEEP stale_rejected=true reconnected=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_MODE_PREVIEW_IPC_CHOICE=REVERT stale_rejected=true reconnected=true' "$normalized"
fi
if [[ "$guest_arg" == --retained-gpu-only ]]; then
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_REAL_USB_DRAG_KMS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_LIVE_DRAG_KMS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_VISIBILITY_KMS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_STACK_KMS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_WAYLAND_FOCUS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_CLIENT_INPUT_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_GPU_XDG_RESIZE_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_GPU_ROLLING_IMPORTS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_48_CLIENT_4_REMOVAL_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_MIXED_GPU_36_DMA_12_SHM_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_REAL_SHM_EGL_REBUILD_12_CLIENT_ACKS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_REAL_DMA_RECOVERY_BACKINGS_36_COMMITS_PASS=true' "$normalized"
  grep -qxF 'MELANIA_QEMU_REAL_MIXED_EGL_REBUILD_12_CLIENT_ACKS_PASS=true' "$normalized"
  for index in $(seq 1 48); do
    if ((index%4==3)); then
      [[ "$(grep -Fxc "MELANIA_QEMU_MIXED_SHM_VERIFIED=$index" "$normalized")" == 1 ]]
    else
      [[ "$(grep -Fxc "MELANIA_QEMU_MIXED_DMA_VERIFIED=$index" "$normalized")" == 1 ]]
    fi
  done
  for index in $(seq 1 52); do
    [[ "$(grep -Fxc "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_KERNEL_VERIFIED=$index" "$normalized")" == 1 ]]
    if ((index <= 48)); then
      [[ "$(grep -Fxc "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT_VERIFIED=$index" "$normalized")" == 1 ]]
    fi
  done
  for slot in 1 2 3 4; do
    [[ "$(grep -Fxc "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_REMOVAL_VERIFIED=$slot" "$normalized")" == 1 ]]
  done
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_USB_RAISE_SENT=true' "$report/qmp-retained-drag.log"
  grep -qxF 'MELANIA_QEMU_RETAINED_GPU_USB_VISIBILITY_SENT=true' "$report/qmp-retained-drag.log"
fi
if [[ "$guest_arg" == --persistent-shm-resize-only || "$guest_arg" == --persistent-dma-resize-only ]]; then
  grep -Eq "^MELANIA_QEMU_PERSISTENT_RESIZE_CRTC_PIXELS=true slot=1 transport=$transport frame=[0-9]+ generation=[0-9]+ serial=[0-9]+$" "$observer_log"
  [[ -s "$report/persistent-${transport}-resize-before.ppm" && -s "$report/persistent-${transport}-resize.ppm" ]]
fi
if [[ "$guest_arg" == --native-xwayland-clipboard-only ]]; then
  grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_TWO_REAL_CRTC_COLORS=true' "$observer_log"
  grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_CLIPBOARD_BIDIRECTIONAL=true' "$observer_log"
fi
if [[ "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_DISTINCT_CRTC_COLORS=true' "$observer_log"
  grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_REAL_MOVE_RESIZE=true' "$observer_log"
  grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_CLIPBOARD_BIDIRECTIONAL=true' "$observer_log"
  if [[ "$guest_arg" == --native-xwayland-mixed ]]; then
    grep -Fxq 'MELANIA_QEMU_NATIVE_XWAYLAND_MIXED_INPUT_AND_SCANOUT=true' "$observer_log"
  fi
fi
echo 'MELANIA_QEMU_FOCUSED_DIRECT_GPU_RESULT=PASS'
