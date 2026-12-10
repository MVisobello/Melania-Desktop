#!/usr/bin/env bash
# Focused, actual native GPU acceptance on a disposable isolated QEMU VM.
# This is not a replacement for the full native KMS/Wayland regression suite.
set -euo pipefail
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] ||
  { echo 'Explicit disposable QEMU opt-in required' >&2; exit 78; }
dual_refresh_inventory=0
dual_refresh_edid=0
dual_refresh_kernel_offers=0
dual_refresh_exact_active=0
dual_refresh_r0=0
dual_refresh_r1_read_only=0
dual_refresh_tagged=0
dual_refresh_late_queue=0
dual_refresh_active_selected=0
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
  translated-preview-revert)
    guest_arg=--translated-preview-revert-only
    vm_timeout=1200
    proof=MELANIA_QEMU_TRANSLATED_PREVIEW_REVERT_PASS=true
    focused=$proof ;;
  preview-rotate-removed)
    guest_arg=--preview-rotate-removed-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_ROTATE_REMOVED_SURVIVOR_PASS=true
    focused=$proof ;;
  preview-survivor-left-150)
    guest_arg=--preview-survivor-left-150-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE_PASS=true
    focused=$proof ;;
  preview-survivor-mixed)
    guest_arg=--preview-survivor-mixed-only
    vm_timeout=1200
    proof=MELANIA_QEMU_PREVIEW_SURVIVOR_MIXED_DPI_PASS=true
    focused=$proof ;;
  dual-refresh-kernel-offers)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-exact-dmt-startup)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-right-rate-test-only)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    dual_refresh_r0=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-right-rate-r1-read-only)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    dual_refresh_r0=1
    dual_refresh_r1_read_only=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-right-rate-active-selected)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    dual_refresh_r0=1
    dual_refresh_r1_read_only=1
    dual_refresh_active_selected=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-right-rate-late-queue)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    dual_refresh_r0=1
    dual_refresh_r1_read_only=1
    dual_refresh_late_queue=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-right-rate-tagged)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_kernel_offers=1
    dual_refresh_exact_active=1
    dual_refresh_r0=1
    dual_refresh_r1_read_only=1
    dual_refresh_tagged=1
    proof=MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true
    focused=MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true ;;
  dual-refresh-edid-inventory)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    dual_refresh_edid=1
    proof=MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true
    focused=MELANIA_QEMU_DUAL_REFRESH_INVENTORY_COMPLETE=true ;;
  dual-refresh-inventory)
    guest_arg=--dual-output-only
    vm_timeout=1200
    dual_refresh_inventory=1
    proof=MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true
    focused=MELANIA_QEMU_DUAL_REFRESH_INVENTORY_COMPLETE=true ;;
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
source "$root/scripts/qemu-focused-signed-apt.sh"
focused_https_canary_valid "$guest_arg" || exit 78
# Preserve the existing workflow opt-in convention; all accepted focused
# VM modes now require signed provisioning before the workload may start.
phase_budget="${MELANIA_QEMU_FOCUSED_PHASE_BUDGET:-}"
case "$phase_budget:$guest_arg" in
  :*|YES_DISPOSABLE_QEMU:--direct-gpu-only|YES_DISPOSABLE_QEMU:--native-xwayland-multihead|\
  YES_DISPOSABLE_QEMU:--gtk-display-rearm-only|YES_DISPOSABLE_QEMU:--gtk-display-half-turn-only) ;;
  *) echo 'Unapproved focused QEMU provisioning budget' >&2; exit 78 ;;
esac
limits="$(focused_qemu_phase_budget "$guest_arg")" ||
  { echo 'No bounded provisioning policy for focused QEMU mode' >&2; exit 78; }
read -r provision_seconds workload_seconds <<< "$limits"
(( workload_seconds <= vm_timeout )) ||
  { echo 'Focused QEMU workload would exceed its previous outer ceiling' >&2; exit 78; }
observer_timeout=$((provision_seconds+workload_seconds))
phase_marker='echo MELANIA_QEMU_FOCUSED_WORKLOAD_START=true > /dev/ttyS0; '

native="$root/target/debug/melania-native"
client="$root/target/debug/qemu-continuous-client"
[[ -x "$native" && -x "$client" ]] || { echo 'Build real native server/client first' >&2; exit 78; }
payload=("melania-native=$native" "melania-continuous-client=$client")
dual_refresh_gate=''
if [[ "$dual_refresh_inventory" == 1 ]]; then
  payload+=("qemu-native-refresh-probe.py=$root/scripts/qemu-native-refresh-probe.py")
  dual_refresh_gate='MELANIA_QEMU_DUAL_REFRESH_INVENTORY=YES_DISPOSABLE_QEMU '
  if [[ "$dual_refresh_edid" == 1 ]]; then
    dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_EDID=YES_DISPOSABLE_QEMU '
  elif [[ "$dual_refresh_kernel_offers" == 1 ]]; then
    dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_KERNEL_OFFERS=YES_DISPOSABLE_QEMU '
    if [[ "$dual_refresh_exact_active" == 1 ]]; then
      dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE=YES_DISPOSABLE_QEMU '
      if [[ "$dual_refresh_r0" == 1 ]]; then
        dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_R0=YES_DISPOSABLE_QEMU '
        if [[ "$dual_refresh_r1_read_only" == 1 ]]; then
          dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_R1_READ_ONLY=YES_DISPOSABLE_QEMU '
          if [[ "$dual_refresh_active_selected" == 1 ]]; then
            dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_ACTIVE_SELECTED=YES_DISPOSABLE_QEMU '
            case "${MELANIA_QEMU_FOCUSED_FRESH_FRAME:-}" in
              '') ;;
              YES_DISPOSABLE_QEMU)
                test "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" = YES_DISPOSABLE_QEMU_GTK
                dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_FRESH_FRAME=YES_DISPOSABLE_QEMU ' ;;
              *) exit 78 ;;
            esac
            case "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" in
              '') ;;
              YES_DISPOSABLE_QEMU) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU ' ;;
              YES_DISPOSABLE_QEMU_GTK) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU_GTK ' ;;
              YES_DISPOSABLE_QEMU_REVERT) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU_REVERT ' ;;
              YES_DISPOSABLE_QEMU_KEEP) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU_KEEP ' ;;
              YES_DISPOSABLE_QEMU_GTK_REVERT) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU_GTK_REVERT ' ;;
              YES_DISPOSABLE_QEMU_GTK_KEEP) dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=YES_DISPOSABLE_QEMU_GTK_KEEP ' ;;
              *) exit 78 ;;
            esac
          fi
          if [[ "$dual_refresh_late_queue" == 1 ]]; then
            dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_LATE_QUEUE=YES_DISPOSABLE_QEMU '
          fi
          if [[ "$dual_refresh_tagged" == 1 ]]; then
            dual_refresh_gate+='MELANIA_QEMU_DUAL_REFRESH_TAGGED=YES_DISPOSABLE_QEMU '
          fi
        fi
      fi
    fi
  fi
fi
if [[ "$guest_arg" == --prepared-vt-only || "$guest_arg" == --idle-vt-only || "$guest_arg" == --pending-vt-only || "$guest_arg" == --dual-idle-vt-only || "$guest_arg" == --gbm-shm-idle-vt-only || "$guest_arg" == --direct-shm-idle-vt-only ]]; then
  payload+=("melania-vt-guest.py=$root/scripts/melania-vt-guest.py")
fi
if [[ "$guest_arg" == --translated-preview-revert-only || "$guest_arg" == --preview-hot-unplug-only || "$guest_arg" == --preview-survivor-only || "$guest_arg" == --preview-survivor-mixed-only || "$guest_arg" == --preview-rotate-removed-only || "$guest_arg" == --preview-survivor-left-150-only || "$guest_arg" == --dual-idle-vt-only || "$guest_arg" == --gbm-shm-idle-vt-only || "$guest_arg" == --direct-shm-only || "$guest_arg" == --direct-shm-idle-vt-only || "$guest_arg" == --direct-shm-alt-boot || "$guest_arg" == --direct-shm-fractional || "$guest_arg" == --bound-absolute-only || "$guest_arg" == --dual-output-only || ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) ]]; then
  two_client="$root/target/debug/qemu-continuous-two-windows"
  [[ -x "$two_client" ]] || { echo 'Build the real two-toplevel Wayland client first' >&2; exit 78; }
  payload+=("melania-two-continuous-client=$two_client")
fi
if [[ "$guest_arg" == --persistent-shm-resize-only || "$guest_arg" == --persistent-dma-resize-only ]]; then
  resize_client="$root/target/debug/qemu-authenticated-resize-client"
  [[ -x "$resize_client" ]] || { echo 'Build authenticated resize client first' >&2; exit 78; }
  payload+=("melania-auth-resize-client=$resize_client")
fi
bootstrap_packages=(seatd libseat1 libinput10 libudev1 libdrm2 libgbm1 libegl1 libgles2
  libxkbcommon0 libwayland-client0 libwayland-server0 libdisplay-info1)
# Only these two focused guest dispatches reach the GDB-backed probe
# functions. Provisioning it everywhere can pull libc debug/dev packages
# and regenerate an initramfs before the graphics test even starts.
gdb_gate=''
case "$guest_arg" in
  --direct-gpu-only|--retained-gpu-only)
    bootstrap_packages+=(gdb)
    gdb_gate='MELANIA_QEMU_DIRECT_GDB=YES_QEMU_VM '
    ;;
esac
if [[ "$guest_arg" == --native-xwayland-clipboard-only || "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  gtk_clipboard="$root/target/debug/melania-qemu-clipboard-gtk"
  [[ -x "$gtk_clipboard" ]] || { echo 'Build the real GTK clipboard client first' >&2; exit 78; }
  payload+=("melania-clipboard-gtk=$gtk_clipboard")
  bootstrap_packages+=(xwayland libgtk-4-1)
fi
if [[ ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only)
      || ( "${dual_refresh_active_selected:-0}" == 1 && ( "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_GTK || "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_GTK_REVERT || "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_GTK_KEEP ) ) ]]; then
  gtk_display="$root/target/debug/melania-gtk-display-fixture"
  [[ -x "$gtk_display" ]] || { echo 'Build the real GTK Settings test harness first' >&2; exit 78; }
  payload+=("melania-gtk-display-fixture=$gtk_display")
  bootstrap_packages+=(libgtk-4-1 xvfb xauth)
fi
report="${MELANIA_QEMU_NATIVE_REPORT_DIR:-$root/reports/qemu-direct-gpu}"
mkdir -p "$report"
report="$(realpath "$report")"
work="$(mktemp -d -t melania-direct-gpu-XXXXXXXX)"
edid_bus_pid=''
trap 'if [[ -n "$edid_bus_pid" ]]; then kill -TERM "$edid_bus_pid" 2>/dev/null || true; wait "$edid_bus_pid" 2>/dev/null || true; fi; rm -rf "$work"' EXIT
cd "$work"
base=https://cloud-images.ubuntu.com/noble/current
image=noble-server-cloudimg-amd64.img
curl --fail --location --retry 3 --connect-timeout 25 --max-time 420 -o "$image" "$base/$image"
curl --fail --location --retry 3 --connect-timeout 25 --max-time 60 -o SHA256SUMS "$base/SHA256SUMS"
grep -E "[[:space:]\\*]${image//./\\.}$" SHA256SUMS > verify.sha256
sha256sum -c verify.sha256
if [[ "$dual_refresh_inventory" == 1 ]]; then
  cp -- verify.sha256 "$report/base-image.sha256"
fi
qemu-img create -q -f qcow2 -F qcow2 -b "$work/$image" overlay.qcow2
# Only the disposable guest overlay grows, not the verified base image.
qemu-img resize -q overlay.qcow2 +4G
genisoimage -quiet -R -J -V MELANIA_BIN -o payload.iso -graft-points \
  "${payload[@]}"
printf '%s\n' 'instance-id: melania-direct-gpu-focused' 'local-hostname: melania-native-qemu' > meta-data
encoded="$(base64 -w0 "$root/scripts/melania-qemu-native-guest.sh")"
# Only package names from the original per-mode inventory are embedded.
for pkg in "${bootstrap_packages[@]}"; do
  [[ "$pkg" =~ ^[a-z0-9][a-z0-9+.-]*$ ]] || { echo 'Invalid disposable package token' >&2; exit 78; }
done
apt_encoded="$(base64 -w0 "$root/scripts/qemu-focused-signed-apt.sh")"
https_canary_prefix=''
if [[ -n "${MELANIA_QEMU_FOCUSED_APT_HTTPS:-}" ]]; then
  focused_https_canary_valid "$guest_arg" || exit 78
  https_canary_prefix='MELANIA_QEMU_FOCUSED_APT_HTTPS=YES_DISPOSABLE_QEMU '
fi
strict_command="${https_canary_prefix}MELANIA_QEMU_FOCUSED_SIGNED_APT=YES_DISPOSABLE_QEMU bash /usr/local/sbin/melania-qemu-focused-apt.sh $guest_arg ${bootstrap_packages[*]} > /dev/ttyS0 2>&1 || { code=\$?; echo MELANIA_QEMU_NATIVE_GUEST_EXIT=\$code > /dev/ttyS0; sync; poweroff -f; exit \$code; }; "
cat > user-data <<EOF
#cloud-config
growpart:
  mode: auto
  devices: ["/"]
resize_rootfs: true
ssh_pwauth: false
disable_root: false
package_update: false
package_upgrade: false
write_files:
  - path: /usr/local/sbin/melania-qemu-native-guest.sh
    permissions: '0700'
    encoding: b64
    content: $encoded
  - path: /usr/local/sbin/melania-qemu-focused-apt.sh
    permissions: '0700'
    encoding: b64
    content: $apt_encoded
runcmd:
  - [ bash, -c, 'modprobe virtio_gpu 2>/dev/null || true; ${strict_command}${phase_marker}${gdb_gate}${dual_refresh_gate:-}bash /usr/local/sbin/melania-qemu-native-guest.sh $guest_arg > /dev/ttyS0 2>&1; code=\$?; echo "MELANIA_QEMU_NATIVE_GUEST_EXIT=\$code" > /dev/ttyS0; sync; poweroff -f' ]
EOF
cloud-localds seed.iso user-data meta-data
serial="$report/serial.log"
: > "$serial"
drag_pid=''
observer_log="$report/qmp-retained-drag.log"
display_backend=none
if [[ "$dual_refresh_edid" == 1 || "$dual_refresh_kernel_offers" == 1 ]]; then
  command -v dbus-daemon >/dev/null && command -v gdbus >/dev/null || exit 78
  qemu-system-x86_64 -display help | grep -Eq '^[[:space:]]*dbus[[:space:]]*$' ||
    { echo 'Stock host QEMU has no D-Bus display module' >&2; exit 78; }
  mkdir -m 0700 "$work/edid-bus"
  edid_socket="$work/edid-bus/control"
  dbus-daemon --session --nofork --address="unix:path=$edid_socket" > "$report/edid-bus.log" 2>&1 &
  edid_bus_pid=$!
  for _ in $(seq 1 50); do
    [[ -S "$edid_socket" ]] && break
    kill -0 "$edid_bus_pid" 2>/dev/null || break
    sleep .05
  done
  [[ -S "$edid_socket" ]] || { echo 'Private EDID session bus did not start' >&2; exit 1; }
  display_backend="dbus,addr=unix:path=$edid_socket"
  observer_log="$report/edid-host-console.log"
  edid_cleanup=()
  if [[ "$dual_refresh_tagged" == 1 || "$dual_refresh_active_selected" == 1 ]]; then
    edid_cleanup+=(--terminal-disposable-on-failure)
  fi
  MELANIA_QEMU_VIRTUAL_EDID_HOST=YES_DISPOSABLE_QEMU \
    python3 "$root/scripts/qemu-native-dual-edid-host.py" --private-socket "$edid_socket" \
      --serial "$serial" --before "$observer_timeout" "${edid_cleanup[@]}" > "$observer_log" 2>&1 &
  drag_pid=$!
fi
if [[ "$guest_arg" == --retained-gpu-only ]]; then
  python3 "$root/scripts/inject-qemu-retained-gpu-drag.py" --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --persistent-shm-resize-only || "$guest_arg" == --persistent-dma-resize-only ]]; then
  transport=shm
  [[ "$guest_arg" != --persistent-dma-resize-only ]] || transport=dmabuf
  observer_log="$report/qmp-persistent-${transport}-resize.log"
  python3 "$root/scripts/inject-qemu-authenticated-resize.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" \
    --output "$report/persistent-${transport}-resize.ppm" --persistent-transport "$transport" \
    --ready-marker 'MELANIA_NATIVE_AUTH_RESIZE_FRAME1_ACK=true' \
    --grant-marker 'MELANIA_NATIVE_GPU_XDG_RESIZE_GRANTED=1' \
    --start 200,160 --end 160,130 --geometry 120,90,400,254 --new-pixel 135,105 \
    > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --bound-absolute-only ]]; then
  observer_log="$report/qmp-native-bound-absolute.log"
  python3 "$root/scripts/inject-qemu-native-bound-absolute.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --direct-shm-fractional ]]; then
  observer_log="$report/qmp-fractional-pointer.log"
  python3 "$root/scripts/inject-qemu-fractional-pointer.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --dual-output-only && "$dual_refresh_inventory" == 0 ]]; then
  observer_log="$report/qmp-native-multihead-pointer.log"
  python3 "$root/scripts/inject-qemu-native-multihead-pointer.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  observer_log="$report/qmp-native-xwayland-multihead.log"
  observer_flags=()
  if [[ "$guest_arg" == --native-xwayland-mixed ]]; then observer_flags+=(--mixed-scale); fi
  python3 "$root/scripts/inject-qemu-native-xwayland-multihead.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" \
    --output "$report/native-xwayland-multihead.ppm" "${observer_flags[@]}" > "$observer_log" 2>&1 &
  drag_pid=$!
elif [[ "$guest_arg" == --native-xwayland-clipboard-only ]]; then
  observer_log="$report/qmp-native-xwayland-clipboard.log"
  python3 "$root/scripts/inject-qemu-native-xwayland.py" \
    --serial "$serial" --qmp "$work/melania-qmp.sock" --timeout "$observer_timeout" \
    --output "$report/native-xwayland-both.ppm" > "$observer_log" 2>&1 &
  drag_pid=$!
fi
display_device=(-vga virtio)
if [[ "$guest_arg" == --direct-shm-alt-boot ]]; then
  display_device=(-vga none -device virtio-vga,xres=1024,yres=768)
elif [[ "$guest_arg" == --translated-preview-revert-only || "$guest_arg" == --preview-hot-unplug-only || "$guest_arg" == --preview-survivor-only || "$guest_arg" == --preview-survivor-mixed-only || "$guest_arg" == --preview-rotate-removed-only || "$guest_arg" == --preview-survivor-left-150-only || "$guest_arg" == --dual-output-only || "$guest_arg" == --bound-absolute-only || ("$guest_arg" == --gtk-display-only || "$guest_arg" == --gtk-display-secondary-only || "$guest_arg" == --gtk-display-late-only || "$guest_arg" == --gtk-display-idle-only || "$guest_arg" == --gtk-display-rearm-only || "$guest_arg" == --gtk-display-repeat-only || "$guest_arg" == --gtk-display-keep-followup-only || "$guest_arg" == --gtk-display-half-turn*-only) || "$guest_arg" == --native-xwayland-multihead || "$guest_arg" == --native-xwayland-mixed ]]; then
  display_device=(-vga none -device virtio-vga,id=melania-display,max_outputs=2)
fi
qemu_bound=(python3 "$root/scripts/qemu-disposable-phase-deadline.py"
  --serial "$serial" --boot "$provision_seconds" --workload "$workload_seconds" --)
set +e
"${qemu_bound[@]}" \
  qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -display "$display_backend" "${display_device[@]}" -serial "file:$serial" -monitor none -no-reboot \
  -qmp "unix:$work/melania-qmp.sock,server=on,wait=off" \
  -device qemu-xhci,id=melania-usb \
  -device usb-kbd,bus=melania-usb.0 -device usb-tablet,bus=melania-usb.0 \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0
status=$?
# Once the VM is gone no observer can obtain a fresh QMP receipt. Do not
# make a failed provisioning run wait out the old readiness observer.
drag_status=0
if [[ -n "$drag_pid" ]]; then
  if (( status != 0 )) || { ! grep -qFx $'MELANIA_QEMU_NATIVE_GUEST_EXIT=0\r' "$serial" &&
     ! grep -qFx 'MELANIA_QEMU_NATIVE_GUEST_EXIT=0' "$serial"; }; then
    kill -TERM "$drag_pid" 2>/dev/null || true
  fi
  wait "$drag_pid"; drag_status=$?
fi
set -e
if [[ "$drag_status" != 0 ]]; then cat "$observer_log" "$serial"; exit 1; fi
if [[ "$guest_arg" == --dual-output-only && "$dual_refresh_inventory" == 0 ]]; then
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
if [[ "$dual_refresh_kernel_offers" == 1 ]]; then
  oracle_flag=--kernel-offers-serial
  if [[ "$dual_refresh_exact_active" == 1 ]]; then oracle_flag=--kernel-offers-active-serial; fi
  if [[ "$dual_refresh_r0" == 1 ]]; then oracle_flag=--kernel-offers-r0-serial; fi
  if [[ "$dual_refresh_r1_read_only" == 1 ]]; then oracle_flag=--kernel-offers-r1-read-only-serial; fi
  if [[ "$dual_refresh_tagged" == 1 ]]; then oracle_flag=--kernel-offers-tagged-serial; fi
  python3 "$root/scripts/qemu-native-refresh-probe.py" "$oracle_flag" "$normalized"
  if [[ "$dual_refresh_late_queue" == 1 ]]; then
    python3 "$root/scripts/qemu-native-refresh-probe.py" --kernel-offers-late-queue-serial "$normalized"
  fi
  if [[ "$dual_refresh_active_selected" == 1 ]]; then
    active_oracle=--kernel-offers-active-selected-serial
    if [[ "${MELANIA_QEMU_FOCUSED_FRESH_FRAME:-}" == YES_DISPOSABLE_QEMU ]]; then
      active_oracle=--kernel-offers-active-client-frame-serial
    elif [[ "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_REVERT || "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_GTK_REVERT ]]; then
      active_oracle=--kernel-offers-active-manual-serial
    elif [[ "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_KEEP || "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
      active_oracle=--kernel-offers-active-kept-serial
    fi
    python3 "$root/scripts/qemu-native-refresh-probe.py" "$active_oracle" "$normalized"
    if [[ -n "${MELANIA_QEMU_FOCUSED_SETTINGS_TRY:-}" ]]; then
      if [[ "$MELANIA_QEMU_FOCUSED_SETTINGS_TRY" == YES_DISPOSABLE_QEMU_GTK ||
            "$MELANIA_QEMU_FOCUSED_SETTINGS_TRY" == YES_DISPOSABLE_QEMU_GTK_REVERT ||
            "$MELANIA_QEMU_FOCUSED_SETTINGS_TRY" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
        awk '
          /^MELANIA_QEMU_GTK_RETAINED_REFRESH_READY=true$/ {ready=NR; n++}
          /^MELANIA_QEMU_GTK_RETAINED_REFRESH_CLICK width=1024 height=768 from=60004 to=74993$/ {click=NR; m++}
          /^MELANIA_QEMU_GTK_RETAINED_REFRESH_QUEUED=true$/ {queued=NR; q++}
          END {exit !(n==1 && m==1 && q==1 && ready<click && click<queued)}
        ' "$normalized"
        if [[ "$MELANIA_QEMU_FOCUSED_SETTINGS_TRY" == YES_DISPOSABLE_QEMU_GTK_REVERT ]]; then
          awk '
            /^MELANIA_QEMU_GTK_RETAINED_REFRESH_QUEUED=true$/ {apply=NR; n++}
            /^MELANIA_QEMU_GTK_RETAINED_REVERT_CLICK=true$/ {click=NR; m++}
            /^MELANIA_QEMU_GTK_RETAINED_REVERT_ACK=true$/ {ack=NR; q++}
            END {exit !(n==1 && m==1 && q==1 && apply<click && click<ack)}
          ' "$normalized"
        elif [[ "$MELANIA_QEMU_FOCUSED_SETTINGS_TRY" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
          awk '
            /^MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993=/ {candidate=NR; n++}
            /^MELANIA_QEMU_GTK_RETAINED_KEEP_CLICK=true$/ {click=NR; m++}
            /^MELANIA_QEMU_GTK_RETAINED_KEEP_ACK=true$/ {ack=NR; q++}
            /^MELANIA_QEMU_ACTIVE_SETTINGS_KEEP_QUEUED=generation:1 remaining_ms:[0-9]+$/ {queued=NR; r++}
            /^MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_KEPT_HELD=/ {held=NR; s++}
            END {exit !(n==1 && m==1 && q==1 && r==1 && s==1 && candidate<click && click<ack && ack<queued && queued<held)}
          ' "$normalized"
        fi
      else
        grep -Exq 'MELANIA_QEMU_ACTIVE_SETTINGS_CATALOG_QUEUED revision=[1-9][0-9]* connector=43 mode=[01]' "$normalized"
      fi
      awk '
        /^MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_TRY_VERIFIED=true$/ {request=NR; n++}
        /^MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate / {commit=NR; m++}
        END {exit !(n==1 && m==1 && request<commit)}
      ' "$normalized"
    fi
  fi
  grep -Fxq 'MELANIA_QEMU_VIRTUAL_EDID_HOST_REQUEST_ACK=true' "$observer_log"
  grep -Fxq 'MELANIA_QEMU_VIRTUAL_EDID_HOST_RESET_ACK=true' "$observer_log"
elif [[ "$dual_refresh_inventory" == 1 ]]; then
  python3 - "$normalized" "$dual_refresh_edid" <<'PY_DUAL_INVENTORY'
import json
from pathlib import Path
import sys
lines=Path(sys.argv[1]).read_text().splitlines()
prefix="MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY="
records=[(i,json.loads(line[len(prefix):])) for i,line in enumerate(lines) if line.startswith(prefix)]
start="MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true"
done="MELANIA_QEMU_DUAL_REFRESH_INVENTORY_COMPLETE=true"
end="MELANIA_QEMU_NATIVE_GUEST_EXIT=0"
if len(records)!=1 or any(lines.count(marker)!=1 for marker in (start,done,end)):
    raise SystemExit("missing unique dual refresh inventory or cleanup receipt")
index, report=records[0]
if not lines.index(start)<index<lines.index(done)<lines.index(end):
    raise SystemExit("invalid dual refresh inventory receipt ordering")
right=report["right"]["rows"]
left=report["left"]
rows=right["offered"]
active_right=(60004,74993) if sys.argv[2]=="1" else (60004,)
if left["refresh_millihz"]!=74994 or report["right"]["refresh_millihz"] not in active_right:
    raise SystemExit("known active dual-head timings were not observed")
result="eligible_exact_pair" if "74993" in rows else "absent_exact_pair"
if (right["result"]!=result or len(rows.get("60004",[]))!=1 or
        (result=="eligible_exact_pair" and len(rows["74993"])!=1)):
    raise SystemExit("invalid dual exact-rate classification")
if sys.argv[2]=="1" and (result!="eligible_exact_pair" or
        sum(line.startswith("MELANIA_QEMU_VIRTUAL_EDID_RIGHT_RAW_SHA256=") for line in lines)!=1 or
        lines.count("MELANIA_QEMU_VIRTUAL_EDID_STOCK_RESTORED=true")!=1):
    raise SystemExit("right factory EDID request alone does not establish exact offered pair and reset")
if sys.argv[2]=="1":
    phases=("BEFORE","AFTER","REOPENED")
    samples=[]
    for phase in phases:
        key=f"MELANIA_QEMU_VIRTUAL_EDID_{phase}_OWNERSHIP="
        matches=[(i,line[len(key):]) for i,line in enumerate(lines) if line.startswith(key)]
        if len(matches)!=1:
            raise SystemExit("missing unique pre-worker right ownership fence")
        samples.append(matches[0])
    event="MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true"
    raw_edid=[i for i,line in enumerate(lines) if line.startswith("MELANIA_QEMU_VIRTUAL_EDID_RIGHT_RAW_SHA256=")]
    if len({s[1] for s in samples})!=1 or lines.count(event)!=1 or len(raw_edid)!=1 or not (
            samples[0][0]<lines.index(event)<samples[1][0]<samples[2][0]<raw_edid[0]<index):
        raise SystemExit("left route and right pre-worker ownership fence not established")
print("MELANIA_QEMU_DUAL_REFRESH_INVENTORY_RESULT="+result)
PY_DUAL_INVENTORY
fi
if [[ "$guest_arg" == --dual-output-only && "$dual_refresh_inventory" == 0 ]]; then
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
