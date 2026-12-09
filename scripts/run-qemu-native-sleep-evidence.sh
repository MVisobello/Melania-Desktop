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
guest_image="${MELANIA_QEMU_SLEEP_IMAGE:-noble}"
sleep_auth="${MELANIA_QEMU_SLEEP_AUTH:-disabled}"
case "$sleep_auth:$source_mode:$guest_image" in
  disabled:*|authenticated:bridge:forky|retained-dual:bridge:forky|retained-dual-pam:bridge:forky|retained-dual-replay:bridge:forky|retained-dual-input:bridge:forky|retained-dual-redraw:bridge:forky) ;;
  *) echo "Authenticated wake is only available in the disposable Forky bridge" >&2; exit 78;;
esac
fresh_import="${MELANIA_QEMU_SLEEP_FRESH_IMPORT:-disabled}"
case "$fresh_import:$sleep_auth:$source_mode:$guest_image" in
  disabled:*|enabled:retained-dual-redraw:bridge:forky) ;;
  *) echo "Fresh GPU import requires the isolated Forky retained-redraw fixture" >&2; exit 78;;
esac
client_protocol="${MELANIA_QEMU_SLEEP_CLIENT_PROTOCOL:-disabled}"
case "$client_protocol:$fresh_import:$sleep_auth:$source_mode:$guest_image" in
  disabled:*|enabled:enabled:retained-dual-redraw:bridge:forky) ;;
  *) echo "Client protocol scope requires the isolated Forky fresh-import fixture" >&2; exit 78;;
esac
x11_identity="${MELANIA_QEMU_SLEEP_X11_IDENTITY:-disabled}"
x11_replay="${MELANIA_QEMU_SLEEP_X11_REPLAY:-disabled}"
case "$x11_replay:$x11_identity:$sleep_auth:$source_mode:$guest_image:$fresh_import" in
  disabled:disabled:*|disabled:enabled:retained-dual-pam:bridge:forky:disabled|enabled:enabled:retained-dual-replay:bridge:forky:disabled|redraw:enabled:retained-dual-replay:bridge:forky:disabled) ;;
  *) echo "X11 identity/replay/F9 requires the isolated Forky dual-PAM fixture" >&2; exit 78;;
esac
pre_dma="${MELANIA_QEMU_SLEEP_PRE_DMA:-disabled}"
case "$pre_dma:$client_protocol" in
  disabled:*|enabled:enabled) ;;
  *) echo "Pre-S3 DMA-BUF requires same-client post-S3 KMS" >&2; exit 78;;
esac
x11_clipboard="${MELANIA_QEMU_SLEEP_X11_CLIPBOARD:-disabled}"
case "$x11_clipboard:$x11_replay:$x11_identity:$source_mode:$guest_image" in
  disabled:*|enabled:redraw:enabled:bridge:forky|usb:redraw:enabled:bridge:forky) ;;
  *) echo "X11 clipboard proof requires the isolated original-client F9 fixture" >&2; exit 78 ;;
esac
if [[ "$x11_clipboard" != disabled ]]; then
  clipboard_broker="$root/target/debug/melania-qemu-x11-wake-clipboard-broker"
  [[ -x "$clipboard_broker" ]] || { echo "Build the limited X11 clipboard broker" >&2; exit 78; }
fi
qmp_flags=()
[[ "$x11_clipboard" != usb ]] || qmp_flags+=(--require-x11-clipboard-usb)
vm_options=(-vga none -net none)
payload_files=()
vm_cpu=max
vm_timeout=520
wake_timeout=465
case "$source_mode" in
  kernel) binary="$root/target/debug/melania-native-sleep-evidence" ;;
  logind)
    binary="$root/target/debug/melania-native-logind-sleep-evidence"
    qmp_flags+=(--require-logind)
    ;;
  bridge)
    binary="$root/target/debug/melania-native"
    client="$root/target/debug/qemu-continuous-two-windows"
    [[ -x "$client" ]] || { echo "Build the real SHM client first" >&2; exit 78; }
    if [[ "$sleep_auth" == retained-dual* ]]; then
      qmp_flags+=(--require-dual-retained)
      [[ "$sleep_auth" == retained-dual ]] || qmp_flags+=(--require-dual-pam)
      if [[ "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
        qmp_flags+=(--require-dual-replay)
      fi
    else
      qmp_flags+=(--require-bridge)
    fi
    if [[ "$sleep_auth" == authenticated ]]; then
      qmp_flags+=(--require-authenticated)
    fi
    # Dedicated VM only: user-mode networking is needed for Ubuntu libs.
    # Do not route the S3 pixel proof through the legacy VGA wrapper.
    # QEMU issue #2520 shows an inactive display after wake with -vga virtio.
    outputs=1
    [[ "$sleep_auth" != retained-dual* ]] || outputs=2
    vm_options=(-vga none -device "virtio-gpu-pci,id=sleep-gpu,max_outputs=$outputs"
                -netdev user,id=net0 -device virtio-net-pci,netdev=net0)
    vm_timeout=960
    wake_timeout=900
    ;;
  *) echo "Invalid sleep source: $source_mode" >&2; exit 78 ;;
esac
if [[ "$x11_identity" == enabled ]]; then
  gtk="$root/target/debug/melania-qemu-x11-sleep-gtk"
  [[ -x "$gtk" ]] || { echo "Build the real GTK/X11 identity fixture first" >&2; exit 78; }
  qmp_flags+=(--require-dual-x11-identity)
  [[ "$x11_replay" == disabled ]] || qmp_flags+=(--require-dual-x11-replay)
  [[ "$x11_replay" != redraw ]] || qmp_flags+=(--require-dual-x11-redraw)
fi
[[ -x "$binary" ]] || { echo "Build the $source_mode sleep probe first" >&2; exit 78; }
report="${MELANIA_QEMU_NATIVE_REPORT_DIR:-$root/reports/qemu-system-sleep-$source_mode}"
mkdir -p "$report"
report="$(realpath "$report")"
work="$(mktemp -d -t melania-qemu-sleep-XXXXXXXX)"
wake_pid=''
vm_pid=''
trap 'for pid in "$wake_pid" "$vm_pid"; do
        [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true
      done
      rm -rf "$work"' EXIT
cd "$work"
case "$guest_image" in
  noble)
    base=https://cloud-images.ubuntu.com/noble/current
    name=noble-server-cloudimg-amd64.img
    algorithm=sha256
    ;;
  forky)
    if [[ "$source_mode" == logind ]]; then
      # Keep the PCI devices, CPU, firmware and D-Bus request the same
      # as the compositor run, but never start a Wayland server or open DRM.
      vm_options=(-vga none -device virtio-gpu-pci,id=sleep-gpu,max_outputs=1
                  -netdev user,id=net0 -device virtio-net-pci,netdev=net0)
      vm_timeout=960
      wake_timeout=900
    elif [[ "$source_mode" != bridge ]]; then
      echo 'Forky comparison requires logind or bridge mode' >&2; exit 78
    fi
    base=https://cloud.debian.org/images/cloud/forky/daily/latest
    name=debian-14-generic-amd64-daily.qcow2
    algorithm=sha512
    # Debian's llvmpipe guest crashed at an AVX2 gather during the
    # first GL finish, before S3. Vary only the emulated CPU feature
    # for this comparison; keep llvmpipe, GBM, and every pixel gate.
    vm_cpu=max,avx2=off
    # The BIOS boot froze at GRUB's "Loading Linux" before serial
    # userspace was reachable. Use the same image's UEFI boot path.
    [[ -r /usr/share/OVMF/OVMF_CODE_4M.fd && -r /usr/share/OVMF/OVMF_VARS_4M.fd ]] ||
      { echo 'Debian guest requires the OVMF firmware files' >&2; exit 78; }
    cp /usr/share/OVMF/OVMF_VARS_4M.fd "$work/OVMF_VARS.fd"
    vm_options+=(-drive if=pflash,unit=0,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd
                 -drive "if=pflash,unit=1,format=raw,file=$work/OVMF_VARS.fd")
    ;;
  *) echo 'Unknown disposable guest image' >&2; exit 78 ;;
esac
if [[ "$x11_replay" == redraw ]]; then
  vm_options+=(-device qemu-xhci,id=wake-usb
               -device usb-kbd,bus=wake-usb.0 -device usb-tablet,bus=wake-usb.0)
elif [[ "$sleep_auth" == authenticated ]]; then
  vm_options+=(-device qemu-xhci,id=wake-usb
               -device usb-kbd,bus=wake-usb.0 -device usb-tablet,bus=wake-usb.0)
  qmp_flags+=(--require-input)
elif [[ "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
  vm_options+=(-device qemu-xhci,id=wake-usb
               -device usb-kbd,bus=wake-usb.0 -device usb-tablet,bus=wake-usb.0)
  qmp_flags+=(--require-dual-input)
  [[ "$sleep_auth" != retained-dual-redraw ]] || qmp_flags+=(--require-dual-redraw)
  [[ "$pre_dma" != enabled ]] || qmp_flags+=(--require-pre-dma)
fi
if [[ "$source_mode" == bridge || "$guest_image" == forky ]]; then
  screen_socket="$work/sleep-proof.sock"
  vm_options+=(-device virtio-serial-pci,id=sleep-proof-bus
               -chardev "socket,id=sleep-proof,path=$screen_socket,server=on,wait=off"
               -device virtserialport,bus=sleep-proof-bus.0,chardev=sleep-proof,name=org.melania.qemu.sleep-proof)
  if [[ "$source_mode" == bridge ]]; then
    qmp_flags+=(--screen-socket "$screen_socket" --screen-report "$report")
  fi
fi
curl --retry 3 --connect-timeout 15 --max-time 300 -fsSL "$base/${algorithm^^}SUMS" -o sums
curl --retry 3 --connect-timeout 15 --max-time 300 -fsSL "$base/$name" -o "$name"
awk -v name="$name" '$2==name || $2=="*"name {print $1"  "name; n++} END{exit n!=1}' sums > verified-image.digest
"${algorithm}sum" -c verified-image.digest
cp verified-image.digest "$report/image.digest"
printf 'guest=%s\ncpu=%s\n' "$guest_image" "$vm_cpu" > "$report/vm-config.txt"
qemu-system-x86_64 --version >> "$report/vm-config.txt"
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
log "MELANIA_QEMU_SYSTEM_SLEEP_KERNEL=$(uname -r)"
work="$(mktemp -d -t melania-guest-sleep-XXXXXXXX)"
observer=''
client_pid=''
x11_pid=''
relay_pid=''
forced_second=''
cleanup() {
  [[ -z "$x11_pid" ]] || kill -TERM "$x11_pid" 2>/dev/null || true
  [[ ! -s "$work/x11.log" ]] || cat "$work/x11.log" > /dev/ttyS0
  [[ -z "$client_pid" ]] || kill -TERM "$client_pid" 2>/dev/null || true
  [[ -z "$relay_pid" ]] || kill -TERM "$relay_pid" 2>/dev/null || true
  [[ -z "$observer" ]] || kill -TERM "$observer" 2>/dev/null || true
  if [[ -n "$forced_second" && "$(cat "${forced_second%/*}/enabled" 2>/dev/null)" == disabled ]]; then
    printf '%s\n' detect > "$forced_second" || true
  fi
  if [[ -s "$work/client.log" ]]; then sed -e '/^MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true$/d' -e '/^MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=[0-9][0-9]*$/d' "$work/client.log" > /dev/ttyS0; fi
  if [[ -s "$work/clock.log" && ! -f "$work/server_log_reported" ]]; then
    cat "$work/clock.log" > /dev/ttyS0
  fi
  rm -rf "$work"
}
trap cleanup EXIT
source_mode="$(cat /mnt/melania-native-sleep/sleep-source)"
sleep_auth="$(cat /mnt/melania-native-sleep/sleep-auth)"
fresh_import="$(cat /mnt/melania-native-sleep/sleep-fresh-import)"
case "$fresh_import:$sleep_auth" in
  disabled:*|enabled:retained-dual-redraw) ;;
  *) fail invalid_fresh_import_fixture ;;
esac
client_protocol="$(cat /mnt/melania-native-sleep/sleep-client-protocol)"
case "$client_protocol:$fresh_import:$sleep_auth" in
  disabled:*|enabled:enabled:retained-dual-redraw) ;;
  *) fail invalid_client_protocol_fixture ;;
esac
unset MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT MELANIA_NATIVE_QEMU_S3_DMABUF_PROTOCOL MELANIA_QEMU_S3_DMABUF_CLIENT
pre_dma="$(cat /mnt/melania-native-sleep/sleep-pre-dma)"
case "$pre_dma:$client_protocol" in
  disabled:*|enabled:enabled) ;;
  *) fail invalid_pre_dma_fixture ;;
esac
unset MELANIA_NATIVE_QEMU_S3_PRE_DMA MELANIA_QEMU_S3_DMABUF_PRE_CLIENT
client_protocol_env=()
if [[ "$pre_dma" == enabled ]]; then
  export MELANIA_NATIVE_QEMU_S3_PRE_DMA=YES_DISPOSABLE_QEMU
  client_protocol_env+=(MELANIA_QEMU_S3_DMABUF_PRE_CLIENT=YES_DISPOSABLE_QEMU)
fi
if [[ "$client_protocol" == enabled ]]; then
  export MELANIA_NATIVE_QEMU_S3_DMABUF_PROTOCOL=YES_DISPOSABLE_QEMU
  client_protocol_env+=(MELANIA_QEMU_S3_DMABUF_CLIENT=YES_DISPOSABLE_QEMU)
fi
x11_identity="$(cat /mnt/melania-native-sleep/sleep-x11-identity)"
x11_replay="$(cat /mnt/melania-native-sleep/sleep-x11-replay)"
case "$x11_replay:$x11_identity:$sleep_auth:$source_mode:$fresh_import" in
  disabled:disabled:*|disabled:enabled:retained-dual-pam:bridge:disabled|enabled:enabled:retained-dual-replay:bridge:disabled|redraw:enabled:retained-dual-replay:bridge:disabled) ;;
  *) fail invalid_x11_identity_fixture ;;
esac
x11_clipboard="$(cat /mnt/melania-native-sleep/sleep-x11-clipboard)"
case "$x11_clipboard:$x11_replay:$x11_identity:$source_mode" in
  disabled:*|enabled:redraw:enabled:bridge|usb:redraw:enabled:bridge) ;;
  *) fail invalid_x11_clipboard_fixture ;;
esac
unset MELANIA_NATIVE_QEMU_X11_WAKE_CLIPBOARD_TOKEN MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN
unset MELANIA_NATIVE_QEMU_X11_WAKE_CLIPBOARD_USB MELANIA_QEMU_X11_WAKE_CLIPBOARD_USB
clip_verify_args=()
clip_expected_input=fixture_control
if [[ "$x11_clipboard" == usb ]]; then
  clip_verify_args+=(--require-usb)
  clip_expected_input=real_usb
fi
clip_client_env=()
unset MELANIA_NATIVE_QEMU_X11_SLEEP_IDENTITY MELANIA_NATIVE_QEMU_X11_SLEEP_REPLAY MELANIA_NATIVE_QEMU_X11_SLEEP_REDRAW
case "$sleep_auth" in disabled|authenticated|retained-dual|retained-dual-pam|retained-dual-replay|retained-dual-input|retained-dual-redraw) ;; *) fail invalid_wake_fixture ;; esac
case "$source_mode" in kernel|logind|bridge) ;; *) fail invalid_sleep_source ;; esac
if [[ "$(cat /mnt/melania-native-sleep/sleep-image)" == forky ]]; then
  # Only in the disposable comparison guests. Keep serial alive through
  # device resume so we can see where the kernel stops, independently of QMP.
  [[ ! -w /sys/module/printk/parameters/console_suspend ]] ||
    printf '%s\n' N > /sys/module/printk/parameters/console_suspend
  [[ ! -w /sys/power/pm_debug_messages ]] ||
    printf '%s\n' 1 > /sys/power/pm_debug_messages
  [[ ! -w /sys/power/pm_print_times ]] ||
    printf '%s\n' 1 > /sys/power/pm_print_times
fi
ready_marker=MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true
if [[ "$source_mode" == bridge ]]; then
  [[ "$(id -u)" == 0 ]] || fail missing_guest_root
  modprobe virtio_gpu || fail missing_virtual_gpu_driver
  [[ -c /dev/dri/card0 && -c /dev/tty1 ]] || fail missing_virtual_drm_or_tty
  systemctl start seatd || fail missing_guest_seatd
  [[ -S /run/seatd.sock ]] || fail missing_guest_seatd_socket
  export XDG_RUNTIME_DIR=/run/melania-native-qemu
  install -d -m 0700 "$XDG_RUNTIME_DIR"
  unset WAYLAND_DISPLAY DISPLAY
  for _ in $(seq 1 50); do
    [[ -c /dev/virtio-ports/org.melania.qemu.sleep-proof ]] && break
    sleep .1
  done
  [[ -c /dev/virtio-ports/org.melania.qemu.sleep-proof ]] || fail missing_protected_capture_device
  # The host must sample the black framebuffer while it is still visible.
  # Relay complete lines live in bridge mode; do not dump them again later.
  mkfifo -m 0600 "$work/bridge.log.pipe"
  tee "$work/clock.log" < "$work/bridge.log.pipe" > /dev/ttyS0 &
  relay_pid=$!
  : > "$work/server_log_reported"
  log 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true'
  fixture=/mnt/melania-native-sleep
  if [[ "$sleep_auth" == retained-dual* ]]; then
    # Match the proven two-head fixture: force only the dormant virtual
    # connector's detect state; the compositor owns the actual modeset.
    first=/sys/class/drm/card0-Virtual-1
    second=/sys/class/drm/card0-Virtual-2
    virtio_bound=0
    for link in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
      if [[ -L "$link" && "$(basename "$(readlink -f "$link")")" == virtio_gpu ]]; then virtio_bound=1; fi
    done
    [[ "$virtio_bound" == 1 && -w "$second/status" &&
       "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
       "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
      fail dual_retained_virtual_baseline_unavailable
    forced_second="$second/status"
    printf '%s\n' on > "$forced_second" || fail dual_retained_virtual_connect_failed
    [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
      fail dual_retained_virtual_secondary_not_dormant
    log 'MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_HEAD_ARMED=true'
    # Keep both existing processes independent of an optical drive that
    # can lose its read queue when the virtual machine resumes.
    fixture="$(mktemp -d /run/melania-dual-sleep.XXXXXX)"
    [[ "$(stat -f -c %T "$fixture")" == tmpfs ]] || fail dual_payload_not_ram
    (cd /mnt/melania-native-sleep && sha256sum probe client) > "$fixture/manifest"
    install -m 0500 /mnt/melania-native-sleep/{probe,client} "$fixture"
    (cd "$fixture" && sha256sum -c --strict manifest) || fail dual_payload_mismatch
    export MELANIA_NATIVE_QEMU_DUAL_RETAINED_SLEEP=YES_DISPOSABLE_QEMU
    export MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU
    export MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU
    # Black boot requires the existing GPU readback oracle; it also checks
    # the expected client colors on each output before the suspend request.
    export MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU
    export MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT=YES_DISPOSABLE_QEMU
    export MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU
    if [[ "$x11_identity" == enabled ]]; then
      (cd /mnt/melania-native-sleep && sha256sum gtk-client) > "$fixture/gtk.manifest"
      install -m 0555 /mnt/melania-native-sleep/gtk-client "$fixture/gtk-client"
      (cd "$fixture" && sha256sum -c --strict gtk.manifest) || fail x11_gtk_payload_mismatch
      if [[ "$x11_clipboard" != disabled ]]; then
        install -m 0555 /mnt/melania-native-sleep/clipboard-broker "$fixture/clipboard-broker"
        cmp /mnt/melania-native-sleep/clipboard-broker "$fixture/clipboard-broker" || fail x11_clipboard_payload_mismatch
        clip_token="$(cat /mnt/melania-native-sleep/sleep-clipboard-token)"
        [[ "$clip_token" =~ ^[0-9a-f]{32}$ ]] || fail x11_clipboard_bad_test_token
        clip_client_env+=(MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN="$clip_token")
        export MELANIA_NATIVE_QEMU_X11_WAKE_CLIPBOARD_TOKEN="$clip_token"
        if [[ "$x11_clipboard" == usb ]]; then
          export MELANIA_NATIVE_QEMU_X11_WAKE_CLIPBOARD_USB=YES_DISPOSABLE_QEMU
          clip_client_env+=(MELANIA_QEMU_X11_WAKE_CLIPBOARD_USB=YES_DISPOSABLE_QEMU)
        fi
      fi
      export MELANIA_NATIVE_QEMU_X11_SLEEP_IDENTITY=YES_DISPOSABLE_QEMU
      if [[ "$x11_replay" != disabled ]]; then
        export MELANIA_NATIVE_QEMU_X11_SLEEP_REPLAY=YES_DISPOSABLE_QEMU
      fi
      [[ "$x11_replay" != redraw ]] || export MELANIA_NATIVE_QEMU_X11_SLEEP_REDRAW=YES_DISPOSABLE_QEMU
      export MELANIA_NATIVE_XWAYLAND=YES_QEMU_VM MELANIA_NATIVE_PERSISTENT_GPU_RESIZE=YES_QEMU_VM
    fi
  fi
  bridge=(timeout --signal=TERM --kill-after=3s 45s "$fixture/probe" --experimental-wayland-seat)
  client_timeout=45
  socket_retries=200
  if [[ "$sleep_auth" == retained-dual* ]]; then
    bridge=(timeout --signal=TERM --kill-after=3s 90s "$fixture/probe" --experimental-wayland-seat)
    client_timeout=90
  fi
  if [[ "$sleep_auth" == retained-dual-pam || "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
    export MELANIA_NATIVE_QEMU_DUAL_RETAINED_PAM=YES_DISPOSABLE_QEMU
    if [[ "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
      export MELANIA_NATIVE_QEMU_DUAL_REPLAY=YES_DISPOSABLE_QEMU
    fi
    if [[ "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
      export MELANIA_NATIVE_QEMU_DUAL_REPLAY_INPUT=YES_DISPOSABLE_QEMU
      if [[ "$sleep_auth" == retained-dual-redraw ]]; then
        export MELANIA_NATIVE_QEMU_DUAL_REPLAY_REDRAW=YES_DISPOSABLE_QEMU
        export MELANIA_QEMU_DUAL_WAKE_REDRAW=YES_DISPOSABLE_QEMU
        if [[ "$fresh_import" == enabled ]]; then
          export MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT=YES_DISPOSABLE_QEMU
        fi
      else
        export MELANIA_QEMU_DUAL_WAKE_INPUT_ONLY=YES_DISPOSABLE_QEMU
      fi
    fi
    bridge=(python3 /mnt/melania-native-sleep/qemu-wake-ordinary-account.py "$fixture")
    socket_retries=800
  elif [[ "$sleep_auth" == authenticated ]]; then
    bridge=(python3 /mnt/melania-native-sleep/qemu-wake-ordinary-account.py)
    client_timeout=80
    socket_retries=400
    export MELANIA_QEMU_SLEEP_POST_AUTH_INPUT=YES_DISPOSABLE_QEMU
  fi
  LIBSEAT_BACKEND=seatd MELANIA_KMS_TEST_ONLY=YES_QEMU_VM MELANIA_EXPERIMENTAL_SEAT=1 \
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_QEMU_SLEEP_QUIESCE=YES_DISPOSABLE_QEMU \
    "${bridge[@]}" < /dev/tty1 > "$work/bridge.log.pipe" 2>&1 &
  observer=$!
  socket=''
  for _ in $(seq 1 "$socket_retries"); do
    [[ -f "$work/clock.log" ]] || { sleep .05; continue; }
    socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/clock.log" | head -n 1)"
    [[ -n "$socket" ]] && break
    kill -0 "$observer" 2>/dev/null || break
    sleep .05
  done
  [[ "$socket" =~ ^melania-native-seat-[0-9]+$ && -S "$XDG_RUNTIME_DIR/$socket" ]] || fail no_bridge_socket
  if [[ "$x11_identity" == enabled ]]; then
    wait_guest_log() {
      local pattern="$1" file="$2"
      for _ in $(seq 1 400); do
        if [[ -f "$file" ]] && grep -Eq "$pattern" "$file"; then return 0; fi
        kill -0 "$observer" 2>/dev/null || break
        sleep .05
      done
      return 1
    }
    wait_guest_log '^MELANIA_NATIVE_XWAYLAND_READY DISPLAY=:[0-9]+$' "$work/clock.log" || fail x11_server_not_ready
    xdisplay="$(sed -n 's/^MELANIA_NATIVE_XWAYLAND_READY DISPLAY=//p' "$work/clock.log")"
    [[ "$xdisplay" =~ ^:[0-9]+$ ]] || fail x11_invalid_display
    account=melania-wake-fixture
    uid="$(id -u "$account")"
    gid="$(id -g "$account")"
    [[ "$uid" != 0 ]] || fail x11_unexpected_fixture_account
    as_account=(setpriv "--reuid=$uid" "--regid=$gid" --clear-groups)
    # Pin slot 1 to the independent Wayland peer before mapping the X11 app.
    GTK_A11Y=none GSK_RENDERER=cairo GDK_SCALE=1 GDK_BACKEND=wayland WAYLAND_DISPLAY="$socket" \
      env "${clip_client_env[@]}" "${as_account[@]}" "$fixture/gtk-client" WAYLAND > "$work/client.log" 2>&1 &
    client_pid=$!
    wait_guest_log '^MELANIA_QEMU_CLIP_WAYLAND_CLIENT_READY=true$' "$work/client.log" || fail x11_wayland_peer_not_ready
    wait_guest_log '^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=1 generation=[1-9][0-9]*$' "$work/clock.log" || fail x11_wayland_peer_not_presented
    GTK_A11Y=none GSK_RENDERER=cairo GDK_SCALE=1 GDK_BACKEND=x11 DISPLAY="$xdisplay" \
      MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=YES_DISPOSABLE_QEMU \
      env "${clip_client_env[@]}" "${as_account[@]}" "$fixture/gtk-client" X11 > "$work/x11.log" 2>&1 &
    x11_pid=$!
    wait_guest_log '^MELANIA_QEMU_X11_CONTINUITY_BEFORE role=X11 ' "$work/x11.log" || fail x11_client_not_mapped
    wait_guest_log '^MELANIA_NATIVE_X11_SLEEP_BEFORE gtk=' "$work/clock.log" || fail x11_role_not_pinned
    gtk_record="$(sed -n 's/^MELANIA_QEMU_X11_CONTINUITY_BEFORE //p' "$work/x11.log")"
    [[ "$gtk_record" =~ ^role=X11\ pid=([1-9][0-9]*)\ start=([1-9][0-9]*)\ xid=(0x[1-9a-f][0-9a-f]*)\ size=[1-9][0-9]*x[1-9][0-9]*$ ]] ||
      fail x11_invalid_gtk_identity
    [[ "${BASH_REMATCH[1]}" == "$x11_pid" ]] || fail x11_wrong_gtk_child
    grep -Fq "MELANIA_NATIVE_X11_SLEEP_BEFORE gtk=$x11_pid gtk_start=${BASH_REMATCH[2]} xid=${BASH_REMATCH[3]} xwayland=" "$work/clock.log" ||
      fail x11_gtk_role_mismatch
    if [[ "$x11_clipboard" != disabled ]]; then
      x11_start="${BASH_REMATCH[2]}"
      wayland_start="$(sed 's/^.*) //' "/proc/$client_pid/stat" | cut -d ' ' -f20)"
      [[ "$wayland_start" =~ ^[1-9][0-9]*$ ]] || fail x11_bad_wayland_peer_start
    fi
  else
    # The existing copied-SHM client's barrier pauses it after the first two
    # callbacks. No VT switch is requested, and we never open the barrier.
    MELANIA_QEMU_PREPARED_VT_CLIENT=DUAL_IDLE_LOSS_DISPOSABLE_QEMU \
    MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM \
    WAYLAND_DISPLAY="$socket" env "${client_protocol_env[@]}" timeout --kill-after=2s "${client_timeout}s" "$fixture/client" \
      > "$work/client.log" 2>&1 &
    client_pid=$!
  fi
  ready_marker=MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true
else
  timeout --kill-after=2s 25s /mnt/melania-native-sleep/probe 25 > "$work/clock.log" 2>&1 &
  observer=$!
fi
for _ in $(seq 1 150); do
  grep -Fqx "$ready_marker" "$work/clock.log" && break
  kill -0 "$observer" 2>/dev/null || break
  sleep .1
done
grep -Fqx "$ready_marker" "$work/clock.log" || fail clock_probe_not_ready
if [[ "$client_protocol" == enabled ]]; then
  for _ in $(seq 1 150); do
    grep -Eq '^MELANIA_CLIENT_S3_PROTOCOL_OLD_PARAMS_STAGED surface=[1-9][0-9]* registry=[1-9][0-9]*$' "$work/client.log" && break
    kill -0 "$client_pid" 2>/dev/null || fail client_protocol_closed_before_retirement
    sleep .1
  done
  [[ "$(grep -Ec '^MELANIA_CLIENT_S3_PROTOCOL_OLD_PARAMS_STAGED surface=[1-9][0-9]* registry=[1-9][0-9]*$' "$work/client.log")" == 1 ]] ||
    fail client_protocol_old_params_not_staged
fi
if [[ "$source_mode" != bridge ]]; then log 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true'; fi
# Kernel ACPI S3, not a VT change or a host VM freeze. The isolated
# private QMP observer checks the "suspended" state before waking it.
if [[ "$source_mode" != kernel ]]; then
  busctl --system --timeout=10s call org.freedesktop.login1 /org/freedesktop/login1 \
    org.freedesktop.login1.Manager Suspend b false || fail logind_suspend_request
else
  printf '%s\n' mem > /sys/power/state || fail guest_suspend_to_ram_failed
fi
status=0
wait "$observer" || status=$?
observer=''
if [[ "$source_mode" == bridge ]]; then
  wait "$relay_pid" || fail bridge_live_log_relay
  relay_pid=''
else
  cat "$work/clock.log" > /dev/ttyS0
  : > "$work/server_log_reported"
fi
((status==0)) || fail "no_confirmed_sleep_gap_exit_$status"
[[ "$(cat /proc/sys/kernel/random/boot_id)" == "$boot_id" ]] || fail guest_rebooted
if [[ "$sleep_auth" == retained-dual* ]]; then
  [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/enabled")" == disabled ]] || fail dual_retained_virtual_baseline_not_restored
  printf '%s\n' detect > "$forced_second" || fail dual_retained_virtual_redetect_failed
  [[ "$(cat "$second/status")" == disconnected ]] || fail dual_retained_virtual_connector_not_restored
  forced_second=''
  log 'MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_BASELINE_RESTORED=true'
fi
dmesg --color=never | grep -E 'PM: suspend (entry|exit)' > "$work/kernel-sleep.log" || fail power_log_missing
# Tag the actual post-wake dmesg readout. Live printk also emits the same
# lines before ordinary userspace resumes; never mix the two sources.
awk 'NR==1 && /PM: suspend entry \(deep\)$/ {entered=1}
     NR==2 && /PM: suspend exit$/ {exited=1}
     END{exit !(NR==2 && entered && exited)}' "$work/kernel-sleep.log" ||
  fail no_matching_suspend_resume
sed 's/^/MELANIA_QEMU_KERNEL_PM_RECEIPT=/' "$work/kernel-sleep.log" > /dev/ttyS0
if [[ "$source_mode" == bridge && "$x11_identity" == enabled ]]; then
  if [[ "$x11_replay" == redraw ]]; then
    ! grep -Eq '^MELANIA_QEMU_X11_CONTINUITY_FAIL=' "$work/x11.log" || fail x11_original_roundtrip_failed
    gtk_before="$(sed -n 's/^MELANIA_QEMU_X11_CONTINUITY_BEFORE //p' "$work/x11.log")"
    gtk_after="$(sed -n 's/^MELANIA_QEMU_X11_CONTINUITY_AFTER //p' "$work/x11.log")"
    [[ -n "$gtk_before" && "$gtk_before" == "$gtk_after" ]] || fail x11_original_f9_roundtrip_missing
    [[ "$(grep -Ec '^MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=(true|false)$' "$work/clock.log")" == 1 ]] || fail x11_f9_kms_receipt_missing
    if [[ "$x11_clipboard" != disabled ]]; then
      python3 /mnt/melania-native-sleep/verify-x11-wake-clipboard.py \
        --bridge "$work/clock.log" --wayland "$work/client.log" --x11 "$work/x11.log" \
        --wayland-id "$client_pid" "$wayland_start" --x11-id "$x11_pid" "$x11_start" \
        --token-file /mnt/melania-native-sleep/sleep-clipboard-token "${clip_verify_args[@]}" || fail x11_unverified_clipboard
      log "MELANIA_QEMU_X11_WAKE_CLIP_BIDIRECTIONAL=true input=$clip_expected_input"
    else
    ! grep -Eq '^MELANIA_QEMU_CLIP_(X11|WAYLAND)_(COPY|PASTE)' "$work/x11.log" "$work/client.log" || fail x11_unexpected_clipboard
    fi
    log 'MELANIA_QEMU_X11_RIGHT_ORIGINAL_GTK_F9_ROUNDTRIP=true'
  else
    ! grep -Eq '^MELANIA_QEMU_X11_CONTINUITY_(AFTER |FAIL=)' "$work/x11.log" || fail unexpected_x11_input
  fi
  before="$(sed -n 's/^MELANIA_NATIVE_X11_SLEEP_BEFORE //p' "$work/clock.log")"
  after="$(sed -n 's/^MELANIA_NATIVE_X11_SLEEP_AFTER //p' "$work/clock.log")"
  [[ -n "$before" && "$before" == "$after" ]] || fail x11_sleep_identity_changed
  grep -Fqx 'MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true' "$work/clock.log" ||
    fail x11_wake_did_not_remain_quiescent
  log 'MELANIA_QEMU_X11_SLEEP_ORIGINAL_GTK_IDENTITY_VERIFIED=true'
elif [[ "$source_mode" == bridge ]]; then
  [[ "$(grep -Fxc 'MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=1 window=A' "$work/client.log")" == 1 &&
     "$(grep -Fxc 'MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 window=B' "$work/client.log")" == 1 ]] ||
    fail missing_real_client_callbacks
  ! grep -Eq '^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=[3-9]' "$work/client.log" ||
    fail unexpected_client_callback_after_quiescence
  grep -Fqx 'MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true' "$work/clock.log" ||
    fail wake_did_not_remain_quiescent
  if [[ "$sleep_auth" == authenticated ]]; then
    wait "$client_pid" || fail restored_wayland_client_input_missing
    client_pid=''
    grep -Fqx 'MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true' "$work/client.log" ||
      fail wrong_restored_wayland_client_target
    log 'MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true'
    [[ "$(sed -n 's/^MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=//p' "$work/client.log")" == "$(seq 1 8)" ]] ||
      fail bad_scoped_wayland_redraw_callbacks
    for frame in $(seq 1 8); do
      log "MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=$frame"
    done
  fi
  if [[ "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
    wait "$client_pid" || fail restored_dual_wayland_client_input_missing
    client_pid=''
    [[ "$(grep -Fxc 'MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true' "$work/client.log")" == 1 ]] ||
      fail wrong_dual_wayland_client_target
    log 'MELANIA_QEMU_DUAL_REPLAY_RIGHT_WAYLAND_INPUT=true'
    if [[ "$sleep_auth" == retained-dual-redraw ]]; then
      [[ "$(sed -n 's/^MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=//p' "$work/client.log")" == 1 ]] ||
        fail bad_dual_wayland_redraw_callback
      log 'MELANIA_QEMU_DUAL_REDRAW_RIGHT_WAYLAND_CALLBACK=1'
    elif grep -q '^MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=' "$work/client.log"; then
      fail unexpected_dual_input_only_redraw
    fi
  fi
  log 'MELANIA_QEMU_SLEEP_TWO_CLIENT_CALLBACKS_VERIFIED=true'
fi
awk -F= '/^MELANIA_NATIVE_(KERNEL_SLEEP_MIN|SLEEP_KERNEL_GAP)_NS=[0-9]+$/ {
  if ($2>=1000000000 && $2<30000000000) n++
} END{exit n!=1}' "$work/clock.log" || fail invalid_suspended_duration
log 'MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true'
log 'MELANIA_NATIVE_SESSION_READY=false'
GUEST
cp "$binary" probe
printf '%s\n' "$source_mode" > sleep-source
printf '%s\n' "$guest_image" > sleep-image
printf '%s\n' "$sleep_auth" > sleep-auth
printf '%s\n' "$fresh_import" > sleep-fresh-import
printf '%s\n' "$client_protocol" > sleep-client-protocol
printf '%s\n' "$x11_identity" > sleep-x11-identity
printf '%s\n' "$x11_replay" > sleep-x11-replay
printf '%s\n' "$x11_clipboard" > sleep-x11-clipboard
if [[ "$x11_clipboard" != disabled ]]; then
  cp "$clipboard_broker" clipboard-broker
  cp "$root/scripts/verify-qemu-x11-wake-clipboard.py" verify-x11-wake-clipboard.py
  python3 -c 'import secrets; print(secrets.token_hex(16))' > sleep-clipboard-token
  payload_files+=(clipboard-broker verify-x11-wake-clipboard.py sleep-clipboard-token)
fi
if [[ "$x11_identity" == enabled ]]; then
  cp "$gtk" gtk-client
  payload_files+=(gtk-client)
fi
printf '%s\n' "$pre_dma" > sleep-pre-dma
if [[ "$sleep_auth" == authenticated || "$sleep_auth" == retained-dual-pam || "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
  cp "$root/melania-native/auth/pam-verifier.c" "$root/scripts/qemu-wake-ordinary-account.py" .
  payload_files+=(pam-verifier.c qemu-wake-ordinary-account.py)
fi
if [[ "$source_mode" == bridge ]]; then
  cp "$client" client
  payload_files+=(client)
fi
genisoimage -quiet -r -V MELANIASLEEP -o payload.iso guest.sh probe sleep-source sleep-image sleep-auth sleep-fresh-import sleep-client-protocol sleep-x11-identity sleep-x11-replay sleep-pre-dma sleep-x11-clipboard "${payload_files[@]}"
printf '%s\n' '#cloud-config' > user-data
if [[ "$source_mode" == bridge ]]; then
  cat >> user-data <<'PACKAGES'
package_update: true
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
PACKAGES
  if [[ "$sleep_auth" == authenticated || "$sleep_auth" == retained-dual-pam || "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
    printf '%s\n' '  - gcc' '  - libc6-dev' '  - libpam0g-dev' >> user-data
  fi
  if [[ "$fresh_import" == enabled ]]; then
    printf '%s\n' '  - acl' >> user-data
  fi
  if [[ "$x11_identity" == enabled ]]; then
    printf '%s\n' '  - xwayland' '  - libgtk-4-1' >> user-data
    [[ "$x11_clipboard" == disabled ]] || printf '%s\n' '  - libxres1' >> user-data
  fi
fi
cat >> user-data <<'USER'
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
  --qmp "$work/wake-qmp.sock" --serial "$serial" --timeout "$wake_timeout" "${qmp_flags[@]}" \
  > "$report/qmp-wake.log" 2>&1 &
wake_pid=$!
timeout --signal=TERM --kill-after=10s "${vm_timeout}s" qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu "$vm_cpu" -smp 2 -m 2048 \
  -display none "${vm_options[@]}" -serial "file:$serial" -monitor none -no-reboot \
  -qmp "unix:$work/wake-qmp.sock,server=on,wait=off" \
  -global ICH9-LPC.disable_s3=0 -rtc base=utc,clock=host \
  -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload &
vm_pid=$!
# Reap both jobs. A failed observer must not leave the disposable VM
# running until its global timeout, but its original error stays in the log.
first=''
first_status=0
wait -n -p first "$wake_pid" "$vm_pid" || first_status=$?
status=0
wake_status=0
if [[ "${first:-}" == "$wake_pid" ]]; then
  wake_pid=''
  wake_status=$first_status
  if ((wake_status!=0)); then kill -TERM "$vm_pid" 2>/dev/null || true; fi
  wait "$vm_pid" || status=$?
elif [[ "${first:-}" == "$vm_pid" ]]; then
  vm_pid=''
  status=$first_status
  if ((status!=0)); then kill -TERM "$wake_pid" 2>/dev/null || true; fi
  wait "$wake_pid" || wake_status=$?
else
  printf '%s\n' 'Could not identify completed QEMU sleep job' >&2
  exit 1
fi
wake_pid=''
vm_pid=''
cat "$report/qmp-wake.log"
sed 's/\r$//' "$serial" > "$report/serial.normalized.log"
cat "$report/serial.normalized.log"
((wake_status==0 && status==0)) || {
  printf 'QEMU sleep test failed (VM=%s, observer=%s)\n' "$status" "$wake_status" >&2
  exit 1
}
grep -Fqx 'MELANIA_QEMU_ACPI_S3_SUSPENDED=true' "$report/qmp-wake.log"
grep -Fqx 'MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true' "$report/qmp-wake.log"
grep -Fqx 'MELANIA_QEMU_POST_RESUME_TEARDOWN=true' "$report/qmp-wake.log"
if [[ "$source_mode" == bridge && "$sleep_auth" != retained-dual* ]]; then
  grep -Fqx 'MELANIA_QEMU_PROTECTED_CRTC_QMP_ALL_BLACK=true' "$report/qmp-wake.log"
  [[ -s "$report/protected-wake.ppm" ]]
  if [[ "$sleep_auth" == authenticated ]]; then
    grep -Fqx 'MELANIA_QEMU_PAM_PREFLIGHT_ACCEPT_AND_DENY=true' "$report/serial.normalized.log"
    grep -Fqx 'MELANIA_QEMU_AUTHENTICATED_CRTC_BOTH_WINDOWS=true' "$report/qmp-wake.log"
    [[ -s "$report/authenticated-wake.ppm" ]]
    grep -Fqx 'MELANIA_QEMU_AUTHENTICATED_REAL_USB_INPUT=true' "$report/qmp-wake.log"
    grep -Fqx 'MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true' "$report/serial.normalized.log"
    grep -Fqx 'MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true' "$report/serial.normalized.log"
    for frame in $(seq 1 8); do
      grep -Fqx "MELANIA_QEMU_AUTHENTICATED_CRTC_REDRAW=$frame" "$report/qmp-wake.log"
      grep -Fqx "MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=$frame" "$report/serial.normalized.log"
      grep -Fqx "MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=$frame" "$report/serial.normalized.log"
      [[ -s "$report/authenticated-redraw-$frame.ppm" ]]
    done
  fi
fi
if [[ "$sleep_auth" == retained-dual* ]]; then
  grep -Fqx 'MELANIA_QEMU_DUAL_PROTECTED_CRTC_QMP_ALL_BLACK=true' "$report/qmp-wake.log"
  [[ -s "$report/dual-protected-wake-0.ppm" && -s "$report/dual-protected-wake-1.ppm" ]]
  if [[ "$sleep_auth" == retained-dual-replay || "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
    grep -Fqx 'MELANIA_QEMU_DUAL_REPLAY_CRTC_WINDOWS_VERIFIED=true' "$report/qmp-wake.log"
    [[ -s "$report/dual-scene-wake-0.ppm" && -s "$report/dual-scene-wake-1.ppm" ]]
  fi
  if [[ "$sleep_auth" == retained-dual-input || "$sleep_auth" == retained-dual-redraw ]]; then
    grep -Fqx 'MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true' "$report/qmp-wake.log"
    grep -Fqx 'MELANIA_QEMU_DUAL_REPLAY_RIGHT_WAYLAND_INPUT=true' "$report/serial.normalized.log"
    if [[ "$sleep_auth" == retained-dual-redraw ]]; then
      grep -Fqx 'MELANIA_QEMU_DUAL_REDRAW_CRTC_WINDOWS_VERIFIED=true' "$report/qmp-wake.log"
      grep -Fqx 'MELANIA_QEMU_DUAL_REDRAW_RIGHT_WAYLAND_CALLBACK=1' "$report/serial.normalized.log"
      [[ -s "$report/dual-redraw-wake-0.ppm" && -s "$report/dual-redraw-wake-1.ppm" ]]
    fi
  fi
fi
if [[ "$x11_replay" != disabled ]]; then
  grep -Fqx 'MELANIA_QEMU_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true' "$report/qmp-wake.log"
  grep -Fqx 'MELANIA_QEMU_X11_RETAINED_PIXELS_BOTH_HEADS_UNCHANGED=true' "$report/qmp-wake.log"
  for head in 0 1; do
    cmp "$report/x11-presleep-$head.ppm" "$report/dual-scene-wake-$head.ppm"
  done
fi
if [[ "$x11_replay" == redraw ]]; then
  grep -Fqx 'MELANIA_QEMU_X11_RIGHT_ORIGINAL_GTK_F9_ROUNDTRIP=true' "$report/serial.normalized.log"
  grep -Fqx 'MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true' "$report/qmp-wake.log"
  grep -Fqx 'MELANIA_QEMU_X11_FRESH_RIGHT_AND_UNCHANGED_LEFT=true' "$report/qmp-wake.log"
fi
if [[ "$x11_clipboard" == usb ]]; then
  grep -Fqx 'MELANIA_QEMU_X11_WAKE_CLIP_BIDIRECTIONAL=true input=real_usb' "$report/serial.normalized.log"
  grep -Fqx 'MELANIA_QEMU_X11_WAKE_CLIP_REAL_USB_COMPLETE=true' "$report/qmp-wake.log"
elif [[ "$x11_clipboard" == enabled ]]; then
  grep -Fqx 'MELANIA_QEMU_X11_WAKE_CLIP_BIDIRECTIONAL=true input=fixture_control' "$report/serial.normalized.log"
fi
if [[ "$fresh_import" == enabled ]]; then
  awk '
    /^MELANIA_QEMU_DUAL_FRESH_IMPORT_GUEST_ACL_ONLY=true$/ { grant=NR }
    /^MELANIA_QEMU_DUAL_FRESH_IMPORT_GUEST_ACL_RESTORED=true$/ { restored=NR }
    /^MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1$/ { callback=NR }
    /^MELANIA_NATIVE_DUAL_WAKE_LOCAL_DMABUF_IMPORT=true formats=[1-9][0-9]*$/ { imports++; import_line=NR }
    /^MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true$/ { revoked=NR }
    END { exit !(grant && grant<callback && imports==1 && callback<import_line && import_line<revoked && revoked<restored) }
  ' "$report/serial.normalized.log" ||
    { echo "Missing or out-of-order local DMA-BUF import after replay" >&2; exit 1; }
else
  ! grep -q '^MELANIA_NATIVE_DUAL_WAKE_LOCAL_DMABUF_IMPORT=' "$report/serial.normalized.log" ||
    { echo "Unexpected fresh import outside the opted-in sleep fixture" >&2; exit 1; }
fi
if [[ "$client_protocol" == enabled ]]; then
  awk '
    /^MELANIA_NATIVE_S3_PROTOCOL_OLD_EXPORTED surface=[1-9][0-9]*$/ { old=NR; surface=$2; olds++ }
    /^MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true$/ { retire=NR }
    /^MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true$/ { pam=NR }
    /^MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1$/ { callback=NR; callbacks++ }
    /^MELANIA_NATIVE_S3_DMA_COMMIT surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { commit=NR; commits++; if ($2!=surface || $3!=buffer) bad=1 }
    /^MELANIA_NATIVE_S3_DMA_KMS_FRONT_VERIFIED connector=[1-9][0-9]* crtc=[1-9][0-9]* old_fb=[1-9][0-9]* fb=[1-9][0-9]* vblank=[0-9]+$/ {
      flip=NR; flips++; split($4,before,"="); split($5,after,"="); if (before[2]==after[2]) bad=1
    }
    /^MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true$/ { captured=NR; captures++ }
    /^MELANIA_NATIVE_S3_DMA_ACK_AFTER_CAPTURE surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { ack=NR; acks++; if ($2!=surface || $3!=buffer) bad=1 }
    /^MELANIA_NATIVE_S3_PROTOCOL_FRESH_EXPORTED surface=[1-9][0-9]*$/ { fresh=NR; exports++; if ($2!=surface) bad=1 }
    /^MELANIA_NATIVE_S3_PROTOCOL_OLD_PARAMS_REFUSED surface=[1-9][0-9]*$/ { stale=NR; refusals++; if ($2!=surface) bad=1 }
    /^MELANIA_NATIVE_S3_PROTOCOL_FRESH_CREATED surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { create=NR; creates++; buffer=$3; if ($2!=surface) bad=1 }
    /^MELANIA_NATIVE_S3_PROTOCOL_FRESH_DESTROYED surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { closed=NR; closes++; if ($2!=surface || $3!=buffer) bad=1 }
    /^MELANIA_NATIVE_S3_DMA_SAME_PEER_PRESENTED=true$/ { proof=NR; proofs++ }
    /^MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true$/ { revoke=NR }
    /^MELANIA_CLIENT_S3_PROTOCOL_OLD_PARAMS_STAGED surface=[1-9][0-9]* registry=[1-9][0-9]*$/ { client_old=NR; oldreg=$3; if ($2!=surface) bad=1 }
    /^MELANIA_CLIENT_S3_PROTOCOL_STALE_REFUSED surface=[1-9][0-9]* registry=[1-9][0-9]*$/ { client_stale=NR; if ($2!=surface || $3!=oldreg) bad=1 }
    /^MELANIA_CLIENT_S3_PROTOCOL_FRESH_CREATED surface=[1-9][0-9]* registry=[1-9][0-9]* buffer=[1-9][0-9]*$/ { client_new=NR; newreg=$3; if ($2!=surface || newreg==oldreg || $4!=buffer) bad=1 }
    /^MELANIA_CLIENT_S3_PROTOCOL_SCOPE_RETIRED surface=[1-9][0-9]* registry=[1-9][0-9]*$/ { client_exit=NR; if ($2!=surface || $3!=newreg) bad=1 }
    /^MELANIA_CLIENT_S3_DMA_COMMIT surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { client_commit=NR; client_commits++; if ($2!=surface || $3!=buffer) bad=1 }
    /^MELANIA_CLIENT_S3_DMA_ACK surface=[1-9][0-9]* buffer=[1-9][0-9]*$/ { client_ack=NR; client_acks++; if ($2!=surface || $3!=buffer) bad=1 }
    END { exit !(olds==1 && callbacks==1 && exports==1 && refusals==1 && creates==1 && closes==1 && proofs==1 &&
      commits==1 && flips==1 && captures==1 && acks==1 && client_commits==1 && client_acks==1 &&
      old<retire && retire<pam && pam<fresh && fresh<stale && stale<create && create<commit && commit<flip &&
      flip<captured && captured<ack && ack<callback && callback<closed && closed<proof && proof<revoke &&
      client_old && client_old<client_stale && client_stale<client_new &&
      client_new<client_commit && client_commit<client_ack && client_ack<client_exit && !bad) }
  ' "$report/serial.normalized.log" ||
    { echo "Missing or out-of-order scoped DMA-BUF KMS presentation" >&2; exit 1; }
  printf '%s\n' 'MELANIA_QEMU_S3_SAME_CLIENT_DMABUF_KMS_PASS=true'
  if [[ "$pre_dma" == enabled ]]; then
    python3 "$root/scripts/verify-qemu-s3-dmabuf-before-after.py" "$report"
    printf '%s\n' 'MELANIA_QEMU_S3_SAME_CLIENT_DMABUF_BEFORE_AND_AFTER_PASS=true'
  fi
else
  ! grep -Eq '^MELANIA_(NATIVE|CLIENT)_S3_(PROTOCOL|DMA|PRE_DMA)_' "$report/serial.normalized.log" ||
    { echo "Unexpected client protocol scope in baseline" >&2; exit 1; }
fi
! grep -Fq 'Kernel panic' "$report/serial.normalized.log" ||
  { echo 'Guest kernel panicked' >&2; exit 1; }
for marker in 'MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true' \
              'MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true' \
              'MELANIA_NATIVE_SESSION_READY=false' \
              'MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0'; do
  grep -Fqx "$marker" "$report/serial.normalized.log" ||
    { echo "Missing real guest receipt: $marker" >&2; exit 1; }
done
