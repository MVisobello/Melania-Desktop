#!/usr/bin/env bash
# QEMU guest ONLY. Actual Rust melania-native binary, never the host GPU.
# A failed DRM ioctl, seat acquisition, rendering or TEST_ONLY is a FAIL.
set -euo pipefail
report() { printf '%s\n' "$*"; }
fatal() { report "MELANIA_QEMU_NATIVE_FAIL=$*"; exit 1; }
# Accept clean exit only when the live-seat quiesce barrier, verified
# rollback identity, device release and shutdown receipt are all ordered.
verify_persistent_exit_order() {
    awk '
      /^MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true$/ && !q {q=NR}
      /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ && !r {r=NR}
      /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ && !d {d=NR}
      /^MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true$/ && !s {s=NR}
      END {exit !(q && q < r && r < d && d < s)}
    ' "$1" || fatal 'persistent_clean_shutdown_receipts_missing_or_out_of_order'
}


# No successful frame ACK or clean shutdown is valid on a revoked lease.
verify_revoked_drain_order() {
  awk '
    /^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=1$/ {if (!k) k=NR}
    /^MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true$/ {if (!h) h=NR}
    /^MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=true$/ {if (!d) d=NR}
    /^MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED=Changed$/ {if (!u) u=NR}
    /^MELANIA_NATIVE_DRM_CHANGE_CANCELED_DRAIN=true$/ {if (!c) c=NR}
    /^MELANIA_RUST_KMS_REVOCATION_ACK_CANCELED=true$/ {if (!a) a=NR}
    /^MELANIA_RUST_KMS_RESTORE_VERIFIED=true$/ {if (!r) r=NR}
    /^MELANIA_NATIVE_IN_PROCESS_KMS_EARLY_STOP=true$/ {if (!j) j=NR}
    /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true$/ {if (!l) l=NR}
    /^MELANIA_(RUST_CONTINUOUS_FRAME_ACKED|NATIVE_CONTINUOUS_KMS_ACK)=/ {bad=1}
    /^MELANIA_NATIVE_PERSISTENT_KMS_(QUIESCED_WITH_LIVE_SEAT|SHUTDOWN_OK)=true$/ {bad=1}
    END {exit !(k && k<h && h<d && d<u && u<c && c<j && a && a<r && r<j && j<l && !bad)}
  ' "$1"
}

# Both the full suite and focused GPU diagnostic run *the same* acceptance
# sequence, with real buffer imports, 12 kernel receipts and CRTC rollback.
run_direct_gpu_probe() {
    local continuous_server=/mnt/melania-native/melania-native
    local continuous_client=/mnt/melania-native/melania-continuous-client
    [[ -x "$continuous_server" && -x "$continuous_client" ]] ||
      fatal 'direct_gpu_client_real_binaries_missing'
    # Real second-process client DMA-BUF -> GLES -> scanout GBM (no CPU staging).
    local -a compositor_command=("$continuous_server" --experimental-wayland-seat)
    local server_timeout=76
    if [[ "${MELANIA_QEMU_DIRECT_GDB:-}" == YES_QEMU_VM ]]; then
      command -v gdb >/dev/null || fatal 'focused_GDB_missing'
      # Only inside the disposable diagnostic VM. Keep stdin on the real
      # VT; gdb propagates the inferior exit code and prints all stacks.
      compositor_command=(gdb --batch --return-child-result
        -ex 'set pagination off' -ex 'set confirm off'
        -ex 'set debuginfod enabled off' -ex 'run --experimental-wayland-seat < /dev/tty1'
        -ex 'thread apply all bt' --args "$continuous_server" --experimental-wayland-seat)
      server_timeout=120
    fi
    direct_gpu_client_server_log="$(mktemp -t melania-direct-gpu-client-kms-server-XXXXXX)"
    direct_gpu_client_client_log="$(mktemp -t melania-direct-gpu-client-kms-client-XXXXXX)"
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
    MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
    MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
      timeout --signal=TERM --kill-after=3s "${server_timeout}s" \
      "${compositor_command[@]}" < /dev/tty1 \
      > "$direct_gpu_client_server_log" 2>&1 &
    direct_gpu_client_server_pid=$!
    direct_gpu_client_socket=''
    for attempt in $(seq 1 300); do
      direct_gpu_client_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$direct_gpu_client_server_log" | head -n 1)"
      [[ -n "$direct_gpu_client_socket" ]] && break
      kill -0 "$direct_gpu_client_server_pid" 2>/dev/null || break
      sleep .1
    done
    if [[ -z "$direct_gpu_client_socket" ]] ||
       ! grep -Fqx 'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' "$direct_gpu_client_server_log"; then
      cat "$direct_gpu_client_server_log"
      kill "$direct_gpu_client_server_pid" 2>/dev/null || true
      fatal 'direct_gpu_client_DRM_compositor_or_actual_EGL_import_global_missing'
    fi
    if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
      MELANIA_QEMU_CLIENT_DIRECT_ORIENTATION=YES_QEMU_VM \
      WAYLAND_DISPLAY="$direct_gpu_client_socket" \
      timeout --signal=TERM --kill-after=3s 65s \
      "$continuous_client" > "$direct_gpu_client_client_log" 2>&1; then
      cat "$direct_gpu_client_server_log" "$direct_gpu_client_client_log"
      # A client can see socket closure before GDB finishes unwinding.
      # Wait for the bounded debugger process to print the actual crash.
      if [[ "${MELANIA_QEMU_DIRECT_GDB:-}" == YES_QEMU_VM ]]; then
        wait "$direct_gpu_client_server_pid" || true
        cat "$direct_gpu_client_server_log"
      else
        kill "$direct_gpu_client_server_pid" 2>/dev/null || true
      fi
      fatal 'direct_gpu_client_real_separate_Wayland_process_failed'
    fi
    if ! wait "$direct_gpu_client_server_pid"; then
      cat "$direct_gpu_client_server_log" "$direct_gpu_client_client_log"
      fatal 'direct_gpu_client_full_KMS_lifecycle_or_real_CRTC_restore_failed'
    fi
    for marker in \
      'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' \
      'MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true' \
      'MELANIA_NATIVE_DIRECT_CLIENT_GBM_SCANOUT_ACK=1' \
      'MELANIA_NATIVE_DIRECT_CLIENT_GBM_SCANOUT_ACK=2' \
      'MELANIA_NATIVE_DIRECT_GPU_XRGB_OUTPUT_BLIT=true' \
      'MELANIA_NATIVE_DIRECT_CLIENT_GBM_12_KMS_FRAMES_PASS=true' \
      'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=1' \
      'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=2' \
      'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
      'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
      'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
      'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true'; do
      grep -Fqx "$marker" "$direct_gpu_client_server_log" ||
        fatal "direct_gpu_client_real_egl_to_KMS_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME1_KMS_ACKED=true' "$direct_gpu_client_client_log" ||
      fatal 'direct_gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame1_callback'
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME2_KMS_ACKED=true' "$direct_gpu_client_client_log" ||
      fatal 'direct_gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame2_callback'
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true' "$direct_gpu_client_client_log" ||
      fatal 'direct_gpu_client_missing_real_XRGB_DMA_BUF_frame2_KMS_callback'
    for index in $(seq 1 12); do
      grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_gpu_client_server_log" ||
        fatal "direct_gpu_client_missing_actual_kernel_KMS_ACK_$index"
      grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$direct_gpu_client_server_log" ||
        fatal "direct_gpu_client_missing_compositor_ACK_$index"
      grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_gpu_client_client_log" ||
        fatal "direct_gpu_client_missing_real_client_release_or_callback_$index"
    done
    grep -Fqx 'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12' "$direct_gpu_client_server_log" ||
      fatal 'direct_gpu_client_in_process_KMS_worker_not_joined'
    if grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=' "$direct_gpu_client_server_log"; then
      fatal 'direct_gpu_client_used_forbidden_cpu_staging'
    fi
    rm -f "$direct_gpu_client_server_log" "$direct_gpu_client_client_log"
    report 'MELANIA_QEMU_DIRECT_CLIENT_GPU_TO_GBM_KMS_12_FRAMES_PASS=true'
    report 'MELANIA_NATIVE_SESSION_READY=false'
    
}

# Independent retained scene proof; identical assertions in focused and full VM.
run_retained_gpu_probe() {
    local continuous_server=/mnt/melania-native/melania-native
    local continuous_client=/mnt/melania-native/melania-continuous-client
    [[ -x "$continuous_server" && -x "$continuous_client" ]] ||
      fatal 'retained_gpu_client_real_binaries_missing'
    local -a compositor_command=("$continuous_server" --experimental-wayland-seat)
    local server_timeout=76
    if [[ "${MELANIA_QEMU_DIRECT_GDB:-}" == YES_QEMU_VM ]]; then
      command -v gdb >/dev/null || fatal 'focused_GDB_missing'
      compositor_command=(gdb --batch --return-child-result
        -ex 'set pagination off' -ex 'set confirm off'
        -ex 'set debuginfod enabled off' -ex 'run --experimental-wayland-seat < /dev/tty1'
        -ex 'thread apply all bt' --args "$continuous_server" --experimental-wayland-seat)
      server_timeout=120
    fi
    # Four real XDG GPU windows; 12 commits followed by one real XDG close.
    rm -f /run/melania-native-qemu/retained-gpu-close-acked{,.pending} /run/melania-native-qemu/retained-gpu-move-acked{,.pending} /run/melania-native-qemu/retained-gpu-visibility-acked{,.pending} /run/melania-native-qemu/retained-gpu-raise-acked{,.pending}
    retained_gpu_client_server_log="$(mktemp -t melania-retained-gpu-client-kms-server-XXXXXX)"
    retained_gpu_client_client_log="$(mktemp -t melania-retained-gpu-client-kms-client-XXXXXX)"
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
    MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
    MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
    MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
    MELANIA_NATIVE_DIRECT_GPU_MOVE=LIVE_RESIZE_QEMU_VM \
    MELANIA_NATIVE_QEMU_FRAME_TARGET=21 \
    MELANIA_QEMU_CONTINUOUS_FRAMES=21 \
      timeout --signal=TERM --kill-after=3s "${server_timeout}s" \
      "${compositor_command[@]}" < /dev/tty1 \
      > "$retained_gpu_client_server_log" 2>&1 &
    retained_gpu_client_server_pid=$!
    retained_gpu_client_socket=''
    for attempt in $(seq 1 300); do
      retained_gpu_client_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$retained_gpu_client_server_log" | head -n 1)"
      [[ -n "$retained_gpu_client_socket" ]] && break
      kill -0 "$retained_gpu_client_server_pid" 2>/dev/null || break
      sleep .1
    done
    if [[ -z "$retained_gpu_client_socket" ]] ||
       ! grep -Fqx 'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' "$retained_gpu_client_server_log"; then
      cat "$retained_gpu_client_server_log"
      kill "$retained_gpu_client_server_pid" 2>/dev/null || true
      fatal 'retained_gpu_client_DRM_compositor_or_actual_EGL_import_global_missing'
    fi
    # Forward only the real server's post-close KMS marker while it runs.
    # Host QMP emits a USB tablet gesture in response, never client IPC.
    (
      ready=false
      held=false
      moved=false
      minimized=false
      restored=false
      client_move=false
      overlap=false
      resize_ready=false
      resize_granted=false
      for attempt in $(seq 1 700); do
        if [[ "$ready" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_CLOSE_KMS_ACK=2' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_READY_FOR_REAL_DRAG=true'
          ready=true
        fi
        if [[ "$ready" == true && "$held" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_HELD_DRAG_ACK=14' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_HELD_DRAG_FRAME14=true'
          held=true
        fi
        if [[ "$held" == true && "$moved" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_MOVE_KMS_ACK=1' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_READY_FOR_MINIMIZE=true'
          moved=true
        fi
        if [[ "$moved" == true && "$minimized" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_ACK=16 slot=1 visible=false' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_MINIMIZED_FRAME16=true'
          minimized=true
        fi
        if [[ "$minimized" == true && "$restored" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_ACK=17 slot=1 visible=true' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_RESTORED_FRAME17=true'
          restored=true
        fi
        if [[ "$restored" == true && "$client_move" == false ]] && grep -Fqx 'MELANIA_NATIVE_GPU_XDG_CLIENT_MOVE_GRANTED=1' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_XDG_MOVE_GRANTED=true'
          client_move=true
        fi
        if [[ "$client_move" == true && "$overlap" == false ]] && grep -Fqx 'MELANIA_NATIVE_RETAINED_GPU_OVERLAP_ACK=18' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_RETAINED_GPU_OVERLAP_FRAME18=true'
          overlap=true
        fi
        if [[ "$overlap" == true && "$resize_ready" == false ]] &&
           grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_CLIENT_INPUT_VERIFIED=true' "$retained_gpu_client_client_log"; then
          report 'MELANIA_QEMU_GPU_XDG_RESIZE_READY=true'
          resize_ready=true
        fi
        if [[ "$resize_ready" == true && "$resize_granted" == false ]] && grep -Fqx 'MELANIA_NATIVE_GPU_XDG_RESIZE_GRANTED=1' "$retained_gpu_client_server_log"; then
          report 'MELANIA_QEMU_GPU_XDG_RESIZE_GRANTED=true'
          resize_granted=true
        fi
        if [[ "$resize_granted" == true ]] &&
           grep -Fqx 'MELANIA_NATIVE_GPU_XDG_LIVE_RESIZE_HELD_ACK=20' "$retained_gpu_client_server_log" &&
           grep -Fqx 'MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_CLIENT_HELD_ACKED=true' "$retained_gpu_client_client_log"; then
          report 'MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_HELD_FRAME20=true'
          exit 0
        fi
        kill -0 "$retained_gpu_client_server_pid" 2>/dev/null || exit 1
        sleep .1
      done
      exit 1
    ) &
    local drag_observer=$!
    if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
      MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
      MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
      MELANIA_QEMU_DIRECT_GPU_MOVE=LIVE_RESIZE_QEMU_VM \
      WAYLAND_DISPLAY="$retained_gpu_client_socket" \
      timeout --signal=TERM --kill-after=3s 65s \
      "$continuous_client" > "$retained_gpu_client_client_log" 2>&1; then
      cat "$retained_gpu_client_server_log" "$retained_gpu_client_client_log"
      if [[ "${MELANIA_QEMU_DIRECT_GDB:-}" == YES_QEMU_VM ]]; then
        wait "$retained_gpu_client_server_pid" || true
        cat "$retained_gpu_client_server_log"
      else
        kill "$retained_gpu_client_server_pid" 2>/dev/null || true
      fi
      fatal 'retained_gpu_client_real_separate_Wayland_process_failed'
    fi
    wait "$drag_observer" || fatal 'retained_gpu_drag_observer_failed'
    if ! wait "$retained_gpu_client_server_pid"; then
      cat "$retained_gpu_client_server_log" "$retained_gpu_client_client_log"
      fatal 'retained_gpu_client_full_KMS_lifecycle_or_real_CRTC_restore_failed'
    fi
    for marker in \
      'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' \
      'MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true' \
      'MELANIA_NATIVE_DIRECT_CLIENT_GBM_SCANOUT_ACK=1' \
      'MELANIA_NATIVE_DIRECT_CLIENT_GBM_SCANOUT_ACK=2' \
      'MELANIA_NATIVE_RETAINED_GPU_FOUR_WINDOW_12_FRAMES_PASS=true' \
      'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=1' \
      'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=2' \
      'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
      'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
      'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
      'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_real_egl_to_KMS_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME1_KMS_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame1_callback'
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME2_KMS_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame2_callback'
    grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_client_missing_real_XRGB_DMA_BUF_frame2_KMS_callback'
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_FOUR_WINDOW_CLIENT_12_ACKS=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_client_missing_four_wayland_window_proof'
    for index in $(seq 1 12); do
      windows=4
      if (( index < 4 )); then windows="$index"; fi
      grep -Fqx "MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=$index windows=$windows" "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_missing_both_independent_GPU_windows_$index"
      grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_missing_actual_kernel_KMS_ACK_$index"
      grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_missing_compositor_ACK_$index"
      grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$retained_gpu_client_client_log" ||
        fatal "retained_gpu_client_missing_real_client_release_or_callback_$index"
    done
    # All four surfaces replace their real GPU allocation twice. Verify
    # resized extents and the erased area after shrinking, not only callbacks.
    for index in $(seq 5 12); do
      grep -q "^MELANIA_NATIVE_RETAINED_GPU_RESIZE_VERIFIED=$index " "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_missing_real_resize_$index"
    done
    for index in 6 8 11 12; do
      grep -Fqx "MELANIA_NATIVE_RETAINED_GPU_SHRINK_CLEARED=$index" "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_client_stale_pixels_after_shrink_$index"
    done
    for marker in \
      'MELANIA_NATIVE_RETAINED_GPU_CLOSE_PIXELS_VERIFIED=2' \
      'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=13 windows=3' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=13' \
      'MELANIA_NATIVE_RETAINED_GPU_CLOSE_KMS_ACK=2' \
      'MELANIA_NATIVE_GPU_ROLE_SLOT_RESERVED=2' \
      'MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=2' \
      'MELANIA_NATIVE_RETAINED_GPU_CLOSE_13_FRAMES_PASS=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" ||
        fatal "retained_gpu_close_missing_$marker"
    done
    grep -q '^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=13 ' "$retained_gpu_client_server_log" ||
      fatal 'retained_gpu_close_missing_bridge_ack'
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_REAL_XDG_CLOSE_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_close_missing_real_client_receipt'
    for marker in \
      'MELANIA_NATIVE_RETAINED_GPU_REAL_DRAG_BEGIN=1' \
      'MELANIA_NATIVE_RETAINED_GPU_MOVE_PIXELS_VERIFIED=1' \
      'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=14 windows=3' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=14' \
      'MELANIA_NATIVE_RETAINED_GPU_MOVE_KMS_ACK=1' \
      'MELANIA_NATIVE_RETAINED_GPU_HELD_DRAG_ACK=14' \
      'MELANIA_NATIVE_RETAINED_GPU_MOVE_FRAME_PIXELS_VERIFIED=14' \
      'MELANIA_NATIVE_RETAINED_GPU_MOVE_FRAME_PIXELS_VERIFIED=15' \
      'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=15 windows=3' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=15' \
      'MELANIA_NATIVE_RETAINED_GPU_LIVE_DRAG_15_FRAMES_PASS=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" || fatal "retained_gpu_drag_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_REAL_DRAG_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_drag_missing_client_receipt'
    for marker in \
      'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_PIXELS_VERIFIED=16 visible=false' \
      'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_PIXELS_VERIFIED=17 visible=true' \
      'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_ACK=16 slot=1 visible=false' \
      'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_ACK=17 slot=1 visible=true' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=16' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=17' \
      'MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_17_FRAMES_PASS=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" || fatal "retained_gpu_visibility_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_VISIBILITY_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_visibility_missing_client_receipt'
    for marker in \
      'MELANIA_NATIVE_RETAINED_GPU_STACK_PIXELS_VERIFIED=18 front=4' \
      'MELANIA_NATIVE_RETAINED_GPU_STACK_PIXELS_VERIFIED=19 front=1' \
      'MELANIA_NATIVE_RETAINED_GPU_OVERLAP_ACK=18' \
      'MELANIA_NATIVE_RETAINED_GPU_RAISE_ACK=19 slot=1' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=18' \
      'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=19' \
      'MELANIA_NATIVE_RETAINED_GPU_STACK_19_FRAMES_PASS=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" || fatal "retained_gpu_stack_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_RAISE_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_raise_missing_client_receipt'
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_WAYLAND_FOCUS_VERIFIED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_missing_real_wayland_focus'
    grep -Fqx 'MELANIA_QEMU_RETAINED_GPU_CLIENT_INPUT_VERIFIED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_missing_real_client_input'
    [[ "$(grep -Fxc 'MELANIA_NATIVE_GPU_XDG_CLIENT_MOVE_GRANTED=1' "$retained_gpu_client_server_log")" == 1 ]] ||
      fatal 'retained_gpu_missing_unique_authenticated_move'
    for marker in 'MELANIA_NATIVE_GPU_XDG_RESIZE_CONFIGURE_ACK=true' \
      'MELANIA_NATIVE_GPU_XDG_RESIZE_KMS_ACK=20' 'MELANIA_NATIVE_GPU_XDG_RESIZE_PIXELS_VERIFIED=20' \
      'MELANIA_NATIVE_GPU_XDG_RESIZE_20_FRAMES_PASS=true' 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=20' \
      'MELANIA_NATIVE_GPU_XDG_LIVE_RESIZE_HELD_ACK=20' 'MELANIA_NATIVE_GPU_XDG_RESIZE_KMS_ACK=21' \
      'MELANIA_NATIVE_GPU_XDG_RESIZE_PIXELS_VERIFIED=21' 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=21' \
      'MELANIA_NATIVE_GPU_XDG_LIVE_RESIZE_21_FRAMES_PASS=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" || fatal "retained_gpu_resize_missing_$marker"
    done
    grep -Fqx 'MELANIA_QEMU_GPU_XDG_RESIZE_CLIENT_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_resize_missing_client_release'
    grep -Fqx 'MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_CLIENT_HELD_ACKED=true' "$retained_gpu_client_client_log" ||
      fatal 'retained_gpu_live_resize_missing_client_held_receipt'
    [[ "$(grep -Fxc 'MELANIA_NATIVE_GPU_XDG_RESIZE_CONFIGURE_ACK=true' "$retained_gpu_client_server_log")" == 2 ]] ||
      fatal 'retained_gpu_live_resize_missing_two_configure_acks'
    grep -Fqx 'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=21' "$retained_gpu_client_server_log" ||
      fatal 'retained_gpu_client_in_process_KMS_worker_not_joined'
    if grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=' "$retained_gpu_client_server_log"; then
      fatal 'retained_gpu_client_used_forbidden_cpu_staging'
    fi
    for marker in 'MELANIA_NATIVE_GPU_INDEPENDENT_NON_MASTER_IMPORTER=true' \
      'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_PEAK=2' \
      'MELANIA_NATIVE_GPU_ROLLING_BACKINGS_PEAK=3' \
      'MELANIA_NATIVE_GPU_ROLLING_SOURCE_BUNDLES_PEAK=3' \
      'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED=14' \
      'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_RETIRED_BEFORE_RESTORE=13' \
      'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_DRAINED=true'; do
      grep -Fqx "$marker" "$retained_gpu_client_server_log" || fatal "rolling_gpu_missing_$marker"
    done
    rm -f "$retained_gpu_client_server_log" "$retained_gpu_client_client_log"
    report 'MELANIA_QEMU_RETAINED_FOUR_WINDOW_GPU_KMS_12_FRAMES_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_REAL_XDG_CLOSE_KMS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_REAL_USB_DRAG_KMS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_LIVE_DRAG_KMS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_VISIBILITY_KMS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_STACK_KMS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_WAYLAND_FOCUS_PASS=true'
    report 'MELANIA_QEMU_RETAINED_GPU_CLIENT_INPUT_PASS=true'
    report 'MELANIA_QEMU_GPU_XDG_RESIZE_PASS=true'
    report 'MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_PASS=true'
    report 'MELANIA_QEMU_GPU_ROLLING_IMPORTS_PASS=true'
    report 'MELANIA_NATIVE_SESSION_READY=false'
    
}

run_persistent_direct_gpu_probe() {
# Persistent retained direct GPU: actual fresh DMA-BUFs from four XDG roles.
# This acceptance is separate from the finite fixture and the SHM GPU path.
local continuous_server=/mnt/melania-native/melania-native
local continuous_client=/mnt/melania-native/melania-continuous-client
[[ -x "$continuous_server" && -x "$continuous_client" ]] || fatal 'persistent_direct_GPU_real_binaries_missing'
direct_persist_server_log="$(mktemp -t melania-direct-persist-server-XXXXXX)"
direct_persist_client_log="$(mktemp -t melania-direct-persist-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$direct_persist_server_log" 2>&1 &
direct_persist_server_pid=$!
direct_persist_socket=''
for attempt in $(seq 1 300); do
  direct_persist_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$direct_persist_server_log" | head -n 1)"
  [[ -n "$direct_persist_socket" ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$direct_persist_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true' "$direct_persist_server_log"; then
  cat "$direct_persist_server_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_server_not_ready'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT=YES_QEMU_VM \
  WAYLAND_DISPLAY="$direct_persist_socket" \
  timeout --signal=TERM --kill-after=3s 240s \
  "$continuous_client" > "$direct_persist_client_log" 2>&1; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_client_failed'
fi
for attempt in $(seq 1 300); do
  [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$direct_persist_server_log" || true)" == 4 ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
sleep 15
if ! kill -0 "$direct_persist_server_pid" 2>/dev/null; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'persistent_direct_GPU_server_died_before_signal'
fi
kill -TERM "$direct_persist_server_pid"
if ! wait "$direct_persist_server_pid"; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'persistent_direct_GPU_rollback_failed'
fi
for index in $(seq 1 52); do
  [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_persist_server_log")" == 1 ]] ||
    fatal "persistent_direct_GPU_missing_kernel_receipt_$index"
  if ((index <= 48)); then
    grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log" ||
      fatal "persistent_direct_GPU_missing_client_receipt_$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log" ||
    fatal "persistent_direct_GPU_missing_removal_$slot"
done
for marker in \
  'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STOPPED_FRAMES=52' \
  'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=52 windows=0' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_PEAK=2' \
  'MELANIA_NATIVE_GPU_INDEPENDENT_NON_MASTER_IMPORTER=true' \
  'MELANIA_NATIVE_GPU_ROLLING_SOURCE_BUNDLES_PEAK=3' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED=48' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_DRAINED=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' \
  'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_ROLLBACK_JOINED=true' \
  'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -Fqx "$marker" "$direct_persist_server_log" || fatal "persistent_direct_GPU_missing_$marker"
done
verify_persistent_exit_order "$direct_persist_server_log"
for marker in \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_IDLE_AFTER_24=true' \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_RESUMED=true' \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT_48_ACKS=true'; do
  grep -Fqx "$marker" "$direct_persist_client_log" || fatal "persistent_direct_GPU_missing_$marker"
done
if grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=' "$direct_persist_server_log"; then
  fatal 'persistent_direct_GPU_used_CPU_readback'
fi
# Preserve unambiguous per-run evidence for host and artifact auditing.
for index in $(seq 1 52); do
  grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_persist_server_log"
  report "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_KERNEL_VERIFIED=$index"
  if ((index <= 48)); then
    grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log"
    report "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT_VERIFIED=$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log"
  report "MELANIA_QEMU_PERSISTENT_DIRECT_GPU_REMOVAL_VERIFIED=$slot"
done
report 'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_48_CLIENT_4_REMOVAL_PASS=true'
cat "$direct_persist_server_log" "$direct_persist_client_log"
rm -f "$direct_persist_server_log" "$direct_persist_client_log"
}

# Two real SHM windows, no DMA-BUF protocol or imports. Independently
# sample both renderer-owned textures on an actual GBM/KMS presentation.
run_direct_shm_only_probe() (
  local server=/mnt/melania-native/melania-native
  local client=/mnt/melania-native/melania-two-continuous-client
  [[ -x "$server" && -x "$client" ]] || fatal 'direct_SHM_binaries_missing'
  local dir server_pid='' client_pid='' socket='' slot i window
  local expected_size="${1:-1280x800}" fractional="${2:-0}"
  local -a server_environment=() client_environment=()
  case "$expected_size" in
    1280x800)
      if [[ "$fractional" == 1 ]]; then
        server_environment+=(MELANIA_NATIVE_DIRECT_SHM_FRACTIONAL_QEMU=YES_DISPOSABLE_QEMU)
        client_environment+=(MELANIA_QEMU_EXPECT_SHM_FRACTIONAL=YES_DISPOSABLE_QEMU)
      else
        server_environment+=(MELANIA_NATIVE_VM_RETAINED_MODE_ROUNDTRIP=YES_DISPOSABLE_QEMU)
      fi ;;
    1024x768)
      server_environment+=(MELANIA_NATIVE_DIRECT_SHM_ALT_MODE=1024x768_DISPOSABLE_QEMU)
      client_environment+=(MELANIA_QEMU_EXPECT_ALT_SHM_MODE=1024x768) ;;
    *) fatal 'unexpected_direct_SHM_boot_fixture' ;;
  esac
  dir="$(mktemp -d -t melania-direct-shm-XXXXXX)"
  if [[ "$expected_size" == 1280x800 && "$fractional" == 0 ]]; then
    client_environment+=(MELANIA_QEMU_LIVE_MODE_CLIENT_SHM=YES_DISPOSABLE_QEMU)
  fi
  cleanup_direct_shm() {
    [[ -z "$client_pid" ]] || kill -TERM "$client_pid" 2>/dev/null || true
    [[ -z "$server_pid" ]] || kill -TERM "$server_pid" 2>/dev/null || true
    cat "$dir/server.log" "$dir/client.log" 2>/dev/null || true
    rm -rf "$dir"
  }
  trap cleanup_direct_shm EXIT
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
  MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
    env "${server_environment[@]}" "$server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  for _ in $(seq 1 300); do
    socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log" | head -n 1)"
    [[ -n "$socket" ]] && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .05
  done
  [[ -n "$socket" ]] || fatal 'direct_SHM_server_not_ready'
  # Let the bridge enter its slow wait before connecting the real client.
  sleep 1
  run_direct_shm_client() {
    MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
    MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM WAYLAND_DISPLAY="$socket" \
      env "${client_environment[@]}" timeout --signal=TERM --kill-after=2s "$1" "$client" > "$dir/client.log" 2>&1
  }
  if [[ "$fractional" == 1 ]]; then
    # Relay only live receipts from the actual Wayland client; the host
    # then injects the next virtual USB motion. A missing event cannot be
    # replaced by a timer or guest-local synthetic coordinates.
    local pointer_ready=0 pointer_step=0
    relay_fractional_pointer() {
      if ((pointer_ready==0)) && grep -Fqx 'MELANIA_QEMU_FRACTIONAL_SHM_POINTER_READY=true' "$dir/client.log"; then
        pointer_ready=1
        report 'MELANIA_QEMU_FRACTIONAL_SHM_POINTER_READY=true'
      fi
      while ((pointer_step<6)) &&
        grep -Fqx "MELANIA_QEMU_FRACTIONAL_SHM_POINTER_STEP=$((pointer_step+1))" "$dir/client.log"; do
        pointer_step=$((pointer_step+1))
        report "MELANIA_QEMU_FRACTIONAL_SHM_POINTER_STEP=$pointer_step"
      done
      return 0
    }
    run_direct_shm_client 100s &
    client_pid=$!
    for _ in $(seq 1 1250); do
      relay_fractional_pointer
      kill -0 "$client_pid" 2>/dev/null || break
      sleep .08
    done
    wait "$client_pid" || fatal 'fractional_SHM_pointer_Wayland_client_failed'
    client_pid=''
    relay_fractional_pointer
    ((pointer_ready==1 && pointer_step==6)) || fatal 'fractional_SHM_pointer_receipts_missing'
  else
    run_direct_shm_client 70s || fatal 'direct_SHM_Wayland_client_failed'
  fi
  for _ in $(seq 1 300); do
    [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$dir/server.log" || true)" == 2 ]] && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .05
  done
  kill -TERM "$server_pid"
  wait "$server_pid" || fatal 'direct_SHM_rollback_failed'
  server_pid=''
  for i in $(seq 1 12); do
    window=A
    (( i%2==1 )) || window=B
    [[ "$(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=$i window=$window" "$dir/client.log")" == 1 ]] ||
      fatal "direct_SHM_missing_unique_callback_$i"
    grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i" "$dir/server.log" ||
      fatal "direct_SHM_missing_kernel_receipt_$i"
  done
  for slot in 1 2; do
    grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$dir/server.log" ||
      fatal "direct_SHM_missing_role_removal_$slot"
  done
  grep -Fqx 'MELANIA_QEMU_DIRECT_SHM_CLIENT_NO_DMABUF=true' "$dir/client.log" ||
    fatal 'direct_SHM_client_did_not_verify_global_absence'
  grep -Fqx 'MELANIA_NATIVE_DIRECT_SHM_ONLY_STARTED=true' "$dir/server.log" &&
    grep -Fqx 'MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true' "$dir/server.log" &&
    grep -Fqx 'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' "$dir/server.log" ||
    fatal 'direct_SHM_missing_GPU_pair_or_rollback'
  grep -Fqx 'MELANIA_NATIVE_GPU_TRANSPORT_CPU_SCRATCH_BYTES=0' "$dir/server.log" ||
    fatal 'direct_SHM_wasted_full_output_CPU_staging'
  grep -Eq "^MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE connector=[1-9][0-9]* size=$expected_size refresh_millihz=[1-9][0-9]*$" "$dir/server.log" ||
    fatal 'direct_SHM_missing_exact_kernel_mode'
  local refresh
  refresh="$(sed -n 's/^MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE .* refresh_millihz=//p' "$dir/server.log")"
  [[ "$refresh" =~ ^[1-9][0-9]*$ ]] &&
    grep -Fqx "MELANIA_NATIVE_WL_OUTPUT_KMS_TIMING=$expected_size refresh_millihz=$refresh" "$dir/server.log" &&
    grep -Fqx "MELANIA_QEMU_DIRECT_SHM_CURRENT_REFRESH_MILLIHZ=$refresh" "$dir/client.log" ||
    fatal 'direct_SHM_current_Wayland_mode_does_not_match_exact_DRM_refresh'
  report "MELANIA_QEMU_DIRECT_SHM_WL_OUTPUT_DRM_REFRESH_MATCH=$refresh"
  local connector scale120=120
  connector="$(sed -n 's/^MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE connector=\([1-9][0-9]*\) .*/\1/p' "$dir/server.log")"
  [[ "$connector" =~ ^[1-9][0-9]*$ ]] || fatal 'direct_SHM_no_unique_presented_connector'
  if [[ "$fractional" == 1 ]]; then scale120=180; fi
  for slot in 1 2; do
    [[ "$(grep -Fxc "MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=$slot connector=$connector scale120=$scale120" "$dir/server.log")" == 1 ]] ||
      fatal "direct_SHM_missing_membership_for_real_connector_$slot"
  done
  grep -Fqx 'MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true' "$dir/client.log" ||
    fatal 'direct_SHM_output_events_missing_on_real_Wayland_connection'
  report "MELANIA_QEMU_DIRECT_SHM_OUTPUT_MEMBERSHIP_CONFIRMED scale120=$scale120"

  grep -Fqx 'MELANIA_NATIVE_ATOMIC_TARGETS_TEST_ONLY_PASS outputs=1' "$dir/server.log" ||
    fatal 'direct_SHM_missing_real_atomic_target_test'
  grep -Eq "^MELANIA_NATIVE_ATOMIC_CANDIDATE_TEST_ONLY_PASS outputs=1 before=$expected_size trial=[1-9][0-9]*x[1-9][0-9]* refresh_millihz=[1-9][0-9]*$" "$dir/server.log" ||
    fatal 'direct_SHM_missing_distinct_atomic_mode_test'


  grep -Eq '^MELANIA_NATIVE_READY_WAKE_SAMPLE idle_waits=[1-9][0-9]* listener=[1-9][0-9]* client=[1-9][0-9]*$' "$dir/server.log" ||
    fatal 'direct_SHM_missing_real_socket_readiness'
  verify_persistent_exit_order "$dir/server.log"
  if [[ "$expected_size" == 1280x800 && "$fractional" == 0 ]]; then
    [[ "$(grep -Fxc 'MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2' "$dir/server.log")" == 1 ]] ||
      fatal 'direct_SHM_missing_retained_mode_frame_test'
    awk '
      /^MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=/ {test=NR}
      /^MELANIA_NATIVE_RETAINED_MODE_APPLIED=1024x768 fb=[1-9][0-9]* vblank=[0-9]+$/ {apply=NR; applied=$2; a++}
      /^MELANIA_NATIVE_RETAINED_MODE_RENDERED_WHILE_ACTIVE fb=[1-9][0-9]* front=[1-9][0-9]*$/ {draw=NR; drawn=$2; front=$3; sub(/^front=/,"fb=",front); g++}
      /^MELANIA_NATIVE_RETAINED_MODE_CONTINUED=1024x768 fb=[1-9][0-9]* vblank=[0-9]+$/ {flip=NR; flipped=$2; d++}
      /^MELANIA_NATIVE_CANDIDATE_INPUT_VIEWPORT=1024x768 windows=2$/ {input=NR; u++}
      /^MELANIA_NATIVE_RESTORED_INPUT_VIEWPORT=1280x800 windows=2$/ {reset=NR; z++}
      /^MELANIA_NATIVE_WAYLAND_LIVE_MODE=1024x768 refresh_millihz=[1-9][0-9]*$/ {pub=NR}
      /^MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_COPIED=true$/ {copy=NR; c++}
      /^MELANIA_NATIVE_LIVE_MODE_CLIENT_OBSERVED=1024x768 refresh_millihz=[1-9][0-9]*$/ {seen=NR}
      /^MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_PIXELS_MATCH=true$/ {pixels=NR; k++}
      /^MELANIA_NATIVE_RETAINED_MODE_REPEAT_RENDER fb=[1-9][0-9]* front=[1-9][0-9]*$/ {redraw=NR; repeat=$2; repeatfront=$3; sub(/^front=/,"fb=",repeatfront); h++}
      /^MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb=[1-9][0-9]* vblank=[0-9]+$/ {present=NR; presented=$2; j++}
      /^MELANIA_NATIVE_WAYLAND_CANDIDATE_FRAME_CALLBACK=true$/ {callback=NR; n++}
      /^MELANIA_NATIVE_CANDIDATE_CALLBACK_CLIENT_CONFIRMED=true$/ {client=NR; o++}
      /^MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true$/ {live=NR; q++}
      /^MELANIA_NATIVE_ROLLBACK_SHM_PIXELS_MATCH fb=[1-9][0-9]* pinned=[1-9][0-9]*$/ {rb=NR; rollbackfb=$2; pinned=$3; sub(/^pinned=/,"fb=",pinned); b++}
      /^MELANIA_NATIVE_RETAINED_MODE_SHM_BACKING_PUBLISHED=true$/ {cache=NR; e++}
      /^MELANIA_NATIVE_NEXT_REGULAR_FRAME_RETAINED_PREVIEW_PIXELS=3 fb=[1-9][0-9]* front=[1-9][0-9]*$/ {regular=NR; regfb=$2; regfront=$3; sub(/^front=/,"fb=",regfront); i++}
      /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=3$/ {ack3=NR; m++}
      /^MELANIA_NATIVE_RETAINED_MODE_RESTORED=1280x800 fb=[1-9][0-9]* vblank=[0-9]+$/ {restore=NR; restored=$2; r++}
      /^MELANIA_NATIVE_RETAINED_MODE_ROUNDTRIP_PASS=true$/ {pass=NR; p++}
      /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2$/ {ack=NR; f++}
      /^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=2 generation=[1-9][0-9]*$/ {bridge=NR; w++}
      END {exit !(test && a==1 && d==1 && r==1 && p==1 && f==1 && g==1 &&
                  apply<draw && draw<flip && drawn==flipped && front==applied &&
                  applied!=restored && applied!=flipped && flipped!=restored &&
                  test<apply && apply<flip && flip<restore && restore<pass && pass<ack &&
                  flip<input && input<pub && u==1 && z==1 && w==1 && restore<reset && reset<bridge && ack<bridge && c==1 && k==1 && pub<copy && copy<seen && h==1 && j==1 && seen<pixels && pixels<redraw && redraw<present && n==1 && o==1 && q==1 &&
                  present<callback && callback<client && client<live && live<rb && rb<restore &&
                  b==1 && e==1 && i==1 && m==1 && restore<pass && pass<cache && cache<reset &&
                  rollbackfb==restored && pinned!=restored && pinned!=applied && pinned!=flipped &&
                  bridge<regular && regular<ack3 && regfront==restored && regfb==pinned &&
                  repeat==applied && repeatfront==flipped && presented==repeat)}
    ' "$dir/server.log" || fatal 'direct_SHM_retained_roundtrip_did_not_restore_before_client_ack'
    [[ "$(grep -Fxc 'MELANIA_NATIVE_WAYLAND_RETAINED_MODE_RECEIPT=true' "$dir/server.log")" == 1 ]] ||
      fatal 'direct_SHM_missing_validated_mode_receipt_in_bridge'
    local live_refresh
    live_refresh="$(sed -n 's/^MELANIA_NATIVE_LIVE_MODE_CLIENT_OBSERVED=1024x768 refresh_millihz=//p' "$dir/server.log")"
    grep -Fqx 'MELANIA_QEMU_WL_OUTPUT_CANDIDATE_CLIENT_COMMIT=true' "$dir/client.log" &&
    grep -Fqx 'MELANIA_QEMU_CANDIDATE_CALLBACK_WHILE_CURRENT=true' "$dir/client.log" &&
    grep -Fqx "MELANIA_QEMU_WL_OUTPUT_LIVE_CANDIDATE=1024x768 refresh_millihz=$live_refresh" "$dir/client.log" &&
    grep -Fqx "MELANIA_QEMU_WL_OUTPUT_LIVE_RESTORED=1280x800 refresh_millihz=$refresh" "$dir/client.log" ||
      fatal 'direct_SHM_live_wl_output_modes_not_observed'
  fi
  if [[ "$expected_size" == 1024x768 ]]; then
    grep -Fqx 'MELANIA_QEMU_DIRECT_SHM_ALT_CLIENT_SIZE=1024x768' "$dir/client.log" ||
      fatal 'alternate_boot_size_not_observed_by_wayland_client'
    report 'MELANIA_QEMU_FOCUSED_DIRECT_SHM_ALT_BOOT_PASS=1024x768'
  fi
  if [[ "$fractional" == 1 ]]; then
    for slot in 1 2; do
      [[ "$(grep -Fxc "MELANIA_NATIVE_FRACTIONAL_SHM_KMS_ENTER=$slot logical=240x149 physical=360x224 scale120=180" "$dir/server.log")" == 1 ]] ||
        fatal "fractional_SHM_missing_unique_output_enter_$slot"
    done
    grep -Fqx 'MELANIA_QEMU_FRACTIONAL_SHM_TWO_PREFERENCES=180,180' "$dir/client.log" &&
    grep -Fqx 'MELANIA_QEMU_FRACTIONAL_SHM_VIEWPORT_PRESENTED=240x149:360x224 callbacks=12' "$dir/client.log" ||
      fatal 'fractional_SHM_missing_confirmed_Wayland_protocol_and_scaled_buffer'
    grep -Fqx 'MELANIA_QEMU_FRACTIONAL_SHM_POINTER_LOGICAL_COORDS=true' "$dir/client.log" ||
      fatal 'fractional_SHM_missing_real_pointer_local_coordinates'
    report 'MELANIA_QEMU_FOCUSED_DIRECT_SHM_FRACTIONAL_PASS=true'
  fi
  report 'MELANIA_QEMU_FOCUSED_DIRECT_SHM_ONLY_PASS=true'
)

# Verify independent Settings-style connections and stale-generation
# rejection against the dedicated private compositor preview socket.
run_direct_mode_preview_choice() (
  local signal="$1" dir launcher='' endpoint='' result=0
  dir="$(mktemp -d -t melania-mode-preview-XXXXXX)"
  trap 'cat "$dir/result" 2>/dev/null || true; if [[ -n "$launcher" ]]; then kill -TERM "$launcher" 2>/dev/null || true; fi; rm -rf "$dir"' EXIT
  MELANIA_NATIVE_VM_MODE_PREVIEW=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_MODE_PREVIEW_IPC=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 76s /mnt/melania-native/melania-native \
      --experimental-qemu-mode-preview < /dev/tty1 > "$dir/result" 2>&1 &
  launcher=$!
  for _ in $(seq 1 300); do
    endpoint="$(sed -n 's/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET=//p' "$dir/result" | head -n 1)"
    [[ -n "$endpoint" ]] && break
    kill -0 "$launcher" 2>/dev/null || break
    sleep .05
  done
  [[ "$endpoint" == "$XDG_RUNTIME_DIR"/melania-*-display-preview.sock && -S "$endpoint" ]] ||
    fatal 'mode_preview_control_target_not_presenting'
  python3 - "$endpoint" "$signal" <<'PY_GUEST' || fatal 'mode_preview_IPC_client_failed'
import os
import socket
import stat
import sys
path, signal = sys.argv[1:]
assert stat.S_IMODE(os.stat(path).st_mode) == 0o600

def request(text):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(4)
        peer.connect(path)
        peer.sendall(text.encode("ascii"))
        peer.shutdown(socket.SHUT_WR)
        with peer.makefile("rb") as stream:
            return stream.read(65)

def status():
    tag, state, generation, left = request("MODE STATUS\n").split()
    assert (tag, state) == (b"MODE", b"PREVIEW")
    assert 0 < int(left) <= 50000
    return int(generation), int(left)

generation, first = status()
assert request(f"MODE KEEP {generation+1}\n") == b"MODE REJECTED\n"
assert request(f"MODE REVERT {generation+1}\n") == b"MODE REJECTED\n"
current, later = status()
assert current == generation and 0 < later < first, (current, later, first)
choice = "KEEP" if signal == "USR1" else "REVERT"
assert request(f"MODE {choice} {generation}\n") == b"MODE OK\n"
if choice == "KEEP":
    assert request("MODE STATUS\n") == b"MODE IDLE\n"
    assert request(f"MODE REVERT {generation}\n") == b"MODE REJECTED\n"
print(f"MELANIA_QEMU_MODE_PREVIEW_IPC_CHOICE={choice} stale_rejected=true reconnected=true")
PY_GUEST
  wait "$launcher" || result=$?
  launcher=''
  ((result==0)) || fatal "mode_preview_choice_exit_${result}"
  grep -Fqx 'MELANIA_NATIVE_QEMU_MODE_PREVIEW_CONSOLE_RESTORED=true' "$dir/result" ||
    fatal 'mode_preview_choice_console_not_restored'
  ! grep -q '^MELANIA_NATIVE_QEMU_MODE_PREVIEW_TIMEOUT_RESTORED=' "$dir/result" ||
    fatal 'mode_preview_decision_ignored'
  if [[ "$signal" == USR1 ]]; then
    awk '
      /^MELANIA_NATIVE_QEMU_MODE_PREVIEW_VISIBLE=/ { split($1,p,"=") }
      /^MELANIA_NATIVE_QEMU_MODE_PREVIEW_KEEP_ACCEPTED_MS=/ {
        split($1,k,"="); if (k[2] ~ /^[0-9]+$/ && k[2]<50000) confirmed++
      }
      /^MELANIA_NATIVE_QEMU_MODE_PREVIEW_KEEP_VERIFIED=/ {
        split($1,m,"="); split($2,t,"=")
        if (m[2]==p[2] && m[2]!="1280x800" && t[2] ~ /^[0-9]+$/ && t[2]>=50000 && t[2]<58000) kept++
      }
      END { exit(confirmed!=1 || kept!=1) }
    ' "$dir/result" || fatal 'mode_preview_did_not_keep_beyond_deadline'
  else
    awk '/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_MANUAL_RESTORED=/ {
      split($1,m,"="); split($2,t,"=")
      if (m[2]=="1280x800" && t[2] ~ /^[0-9]+$/ && t[2]<50000) reverted++
    } END { exit(reverted!=1) }' "$dir/result" || fatal 'mode_preview_did_not_revert_before_deadline'
  fi
)

run_shm_context_recovery_probe() {
# Twelve real SHM frames across four XDG roles on the same connection.
# Require an actual later KMS receipt after EGL context recreation.
local continuous_server=/mnt/melania-native/melania-native
local continuous_client=/mnt/melania-native/melania-continuous-client
[[ -x "$continuous_server" && -x "$continuous_client" ]] || fatal 'persistent_direct_GPU_real_binaries_missing'
direct_persist_server_log="$(mktemp -t melania-direct-persist-server-XXXXXX)"
direct_persist_client_log="$(mktemp -t melania-direct-persist-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
MELANIA_NATIVE_VM_REBUILD_SHM_CONTEXT=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$direct_persist_server_log" 2>&1 &
direct_persist_server_pid=$!
direct_persist_socket=''
for attempt in $(seq 1 300); do
  direct_persist_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$direct_persist_server_log" | head -n 1)"
  [[ -n "$direct_persist_socket" ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$direct_persist_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true' "$direct_persist_server_log"; then
  cat "$direct_persist_server_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_server_not_ready'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_MIXED_SHM_GPU_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_SHM_RECOVERY_CLIENT=YES_QEMU_VM \
  WAYLAND_DISPLAY="$direct_persist_socket" \
  timeout --signal=TERM --kill-after=3s 240s \
  "$continuous_client" > "$direct_persist_client_log" 2>&1; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_client_failed'
fi
for attempt in $(seq 1 300); do
  [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$direct_persist_server_log" || true)" == 4 ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if ! kill -0 "$direct_persist_server_pid" 2>/dev/null; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'SHM_recovery_server_died_before_shutdown'
fi
kill -TERM "$direct_persist_server_pid"
if ! wait "$direct_persist_server_pid"; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'SHM_recovery_rollback_failed'
fi
cat "$direct_persist_server_log" "$direct_persist_client_log"
grep -Fqx 'MELANIA_NATIVE_SHM_EGL_CONTEXT_REBUILT frame=1 windows=1' "$direct_persist_server_log" ||
  fatal 'SHM_recovery_missing_context_rebuild'
for index in $(seq 1 12); do
  grep -Fqx "MELANIA_NATIVE_RETAINED_SHM_KERNEL_ACK=$index" "$direct_persist_server_log" ||
    fatal "SHM_recovery_missing_kernel_ack_$index"
  grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log" ||
    fatal "SHM_recovery_missing_client_ack_$index"
  if ((index>1)); then
    grep -Fqx "MELANIA_NATIVE_SHM_EGL_CONTEXT_ACTIVE_FRAME=$index" "$direct_persist_server_log" ||
      fatal "SHM_recovery_missing_new_context_frame_$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log" ||
    fatal "SHM_recovery_missing_removal_$slot"
done
for marker in   'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STOPPED_FRAMES=16'   'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=16 windows=0'   'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED=0'   'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true'   'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true'; do
  grep -Fqx "$marker" "$direct_persist_server_log" || fatal "SHM_recovery_missing_$marker"
done
grep -Fqx 'MELANIA_QEMU_SHM_RECOVERY_CLIENT_12_ACKS=true' "$direct_persist_client_log" ||
  fatal 'SHM_recovery_missing_client_completion'
report 'MELANIA_QEMU_REAL_SHM_EGL_REBUILD_12_CLIENT_ACKS_PASS=true'
rm -f "$direct_persist_server_log" "$direct_persist_client_log"
}

run_mixed_context_recovery_probe() {
# Twelve real mixed DMA-BUF/SHM frames across four XDG roles.
# Require an actual later KMS receipt after EGL context recreation.
local continuous_server=/mnt/melania-native/melania-native
local continuous_client=/mnt/melania-native/melania-continuous-client
[[ -x "$continuous_server" && -x "$continuous_client" ]] || fatal 'persistent_direct_GPU_real_binaries_missing'
direct_persist_server_log="$(mktemp -t melania-direct-persist-server-XXXXXX)"
direct_persist_client_log="$(mktemp -t melania-direct-persist-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
MELANIA_NATIVE_VM_RETAIN_DMA_RECOVERY=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_VM_REBUILD_MIXED_CONTEXT=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$direct_persist_server_log" 2>&1 &
direct_persist_server_pid=$!
direct_persist_socket=''
for attempt in $(seq 1 300); do
  direct_persist_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$direct_persist_server_log" | head -n 1)"
  [[ -n "$direct_persist_socket" ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$direct_persist_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true' "$direct_persist_server_log"; then
  cat "$direct_persist_server_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_server_not_ready'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_MIXED_SHM_GPU_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_MIXED_RECOVERY_CLIENT=YES_QEMU_VM \
  WAYLAND_DISPLAY="$direct_persist_socket" \
  timeout --signal=TERM --kill-after=3s 240s \
  "$continuous_client" > "$direct_persist_client_log" 2>&1; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_client_failed'
fi
for attempt in $(seq 1 300); do
  [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$direct_persist_server_log" || true)" == 4 ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if ! kill -0 "$direct_persist_server_pid" 2>/dev/null; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'mixed_recovery_server_died_before_shutdown'
fi
kill -TERM "$direct_persist_server_pid"
if ! wait "$direct_persist_server_pid"; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'mixed_recovery_rollback_failed'
fi
cat "$direct_persist_server_log" "$direct_persist_client_log"
grep -Fqx 'MELANIA_NATIVE_MIXED_EGL_CONTEXT_REBUILT frame=4 shm=2 dma=2' "$direct_persist_server_log" ||
  fatal 'mixed_recovery_missing_context_rebuild'
for index in $(seq 1 12); do
  if ((index%4==0 || index%4==3)); then
    grep -Fqx "MELANIA_NATIVE_RETAINED_SHM_KERNEL_ACK=$index" "$direct_persist_server_log" ||
      fatal "mixed_recovery_missing_SHM_kernel_ack_$index"
  else
    [[ "$(grep -c "^MELANIA_NATIVE_DMA_RECOVERY_BACKING_ACK=$index " "$direct_persist_server_log" || true)" == 1 ]] ||
      fatal "mixed_recovery_missing_DMA_backing_ack_$index"
  fi
  grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_persist_server_log" ||
    fatal "mixed_recovery_missing_kernel_ack_$index"
  grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log" ||
    fatal "mixed_recovery_missing_client_ack_$index"
  if ((index>4)); then
    grep -Fqx "MELANIA_NATIVE_MIXED_EGL_CONTEXT_ACTIVE_FRAME=$index" "$direct_persist_server_log" ||
      fatal "mixed_recovery_missing_new_context_frame_$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log" ||
    fatal "mixed_recovery_missing_removal_$slot"
done
for marker in   'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STOPPED_FRAMES=16'   'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=16 windows=0'   'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED=6'   'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true'   'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true'; do
  grep -Fqx "$marker" "$direct_persist_server_log" || fatal "mixed_recovery_missing_$marker"
done
grep -Fqx 'MELANIA_QEMU_MIXED_RECOVERY_CLIENT_12_ACKS=true' "$direct_persist_client_log" ||
  fatal 'mixed_recovery_missing_client_completion'
report 'MELANIA_QEMU_REAL_MIXED_EGL_REBUILD_12_CLIENT_ACKS_PASS=true'
rm -f "$direct_persist_server_log" "$direct_persist_client_log"
}

run_mixed_retained_gpu_probe() {
# Separate mixed retained GPU proof: 36 actual DMA-BUF and 12 wl_shm commits.
# This acceptance is separate from the finite fixture and the SHM GPU path.
local continuous_server=/mnt/melania-native/melania-native
local continuous_client=/mnt/melania-native/melania-continuous-client
[[ -x "$continuous_server" && -x "$continuous_client" ]] || fatal 'persistent_direct_GPU_real_binaries_missing'
direct_persist_server_log="$(mktemp -t melania-direct-persist-server-XXXXXX)"
direct_persist_client_log="$(mktemp -t melania-direct-persist-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
MELANIA_NATIVE_VM_RETAIN_DMA_RECOVERY=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$direct_persist_server_log" 2>&1 &
direct_persist_server_pid=$!
direct_persist_socket=''
for attempt in $(seq 1 300); do
  direct_persist_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$direct_persist_server_log" | head -n 1)"
  [[ -n "$direct_persist_socket" ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$direct_persist_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true' "$direct_persist_server_log"; then
  cat "$direct_persist_server_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_server_not_ready'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_MIXED_SHM_GPU_CLIENT=YES_QEMU_VM \
  WAYLAND_DISPLAY="$direct_persist_socket" \
  timeout --signal=TERM --kill-after=3s 240s \
  "$continuous_client" > "$direct_persist_client_log" 2>&1; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  kill -TERM "$direct_persist_server_pid" 2>/dev/null || true
  fatal 'persistent_direct_GPU_client_failed'
fi
for attempt in $(seq 1 300); do
  [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$direct_persist_server_log" || true)" == 4 ]] && break
  kill -0 "$direct_persist_server_pid" 2>/dev/null || break
  sleep .1
done
sleep 15
if ! kill -0 "$direct_persist_server_pid" 2>/dev/null; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'persistent_direct_GPU_server_died_before_signal'
fi
kill -TERM "$direct_persist_server_pid"
if ! wait "$direct_persist_server_pid"; then
  cat "$direct_persist_server_log" "$direct_persist_client_log"
  fatal 'persistent_direct_GPU_rollback_failed'
fi
for index in $(seq 1 52); do
  [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_persist_server_log")" == 1 ]] ||
    fatal "persistent_direct_GPU_missing_kernel_receipt_$index"
  if ((index <= 48)); then
    grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log" ||
      fatal "persistent_direct_GPU_missing_client_receipt_$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log" ||
    fatal "persistent_direct_GPU_missing_removal_$slot"
done
for marker in \
  'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STOPPED_FRAMES=52' \
  'MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK=52 windows=0' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_PEAK=2' \
  'MELANIA_NATIVE_GPU_INDEPENDENT_NON_MASTER_IMPORTER=true' \
  'MELANIA_NATIVE_GPU_ROLLING_SOURCE_BUNDLES_PEAK=3' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED=36' \
  'MELANIA_NATIVE_GPU_ROLLING_IMPORTS_DRAINED=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' \
  'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_ROLLBACK_JOINED=true' \
  'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -Fqx "$marker" "$direct_persist_server_log" || fatal "persistent_direct_GPU_missing_$marker"
done
verify_persistent_exit_order "$direct_persist_server_log"
for marker in \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_IDLE_AFTER_24=true' \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_RESUMED=true' \
  'MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT_48_ACKS=true'; do
  grep -Fqx "$marker" "$direct_persist_client_log" || fatal "persistent_direct_GPU_missing_$marker"
done
if grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=' "$direct_persist_server_log"; then
  fatal 'persistent_direct_GPU_used_CPU_readback'
fi
# Match real upload, DRM receipt and client callback for each SHM frame.
for index in $(seq 1 48); do
  if ((index%4==3)); then
    [[ "$(grep -c "^MELANIA_NATIVE_RETAINED_SHM_GPU_UPLOAD=$index " "$direct_persist_server_log")" == 1 ]] ||
      fatal "mixed_GPU_missing_SHM_upload_$index"
    [[ "$(grep -Fxc "MELANIA_NATIVE_RETAINED_SHM_KERNEL_ACK=$index" "$direct_persist_server_log")" == 1 ]] ||
      fatal "mixed_GPU_missing_SHM_kernel_receipt_$index"
    [[ "$(grep -Fxc "MELANIA_NATIVE_RETAINED_SHM_KMS_ACK=$index" "$direct_persist_server_log")" == 1 ]] ||
      fatal "mixed_GPU_missing_SHM_compositor_receipt_$index"
    [[ "$(grep -Fxc "MELANIA_QEMU_MIXED_SHM_CLIENT_ACK=$index" "$direct_persist_client_log")" == 1 ]] ||
      fatal "mixed_GPU_missing_SHM_client_receipt_$index"
    report "MELANIA_QEMU_MIXED_SHM_VERIFIED=$index"
  else
    [[ "$(grep -Fxc "MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=$index" "$direct_persist_server_log")" == 1 ]] ||
      fatal "mixed_GPU_missing_DMA_BUF_receipt_$index"
    report "MELANIA_QEMU_MIXED_DMA_VERIFIED=$index"
  fi
done
# A DMA recovery image is an independent GPU allocation, not a client BO.
# Require one verified receipt for each actual DMA commit and none for SHM.
for index in $(seq 1 48); do
  count="$(grep -c "^MELANIA_NATIVE_DMA_RECOVERY_BACKING_ACK=$index " "$direct_persist_server_log" || true)"
  if ((index%4==3)); then
    [[ "$count" == 0 ]] || fatal "SHM_frame_has_DMA_recovery_receipt_$index"
  else
    [[ "$count" == 1 ]] || fatal "missing_confirmed_DMA_recovery_backing_$index"
  fi
done
grep -Fqx 'MELANIA_NATIVE_CONFIRMED_DMA_RECOVERY frame=52 windows=0 bytes=0' "$direct_persist_server_log" ||
  fatal 'DMA_recovery_backings_not_retired_after_window_removal'
report 'MELANIA_QEMU_REAL_DMA_RECOVERY_BACKINGS_36_COMMITS_PASS=true'
# Preserve unambiguous per-run evidence for host and artifact auditing.
for index in $(seq 1 52); do
  grep -Fqx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$direct_persist_server_log"
  report "MELANIA_QEMU_MIXED_GPU_KERNEL_VERIFIED=$index"
  if ((index <= 48)); then
    grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$direct_persist_client_log"
    report "MELANIA_QEMU_MIXED_GPU_CLIENT_VERIFIED=$index"
  fi
done
for slot in 1 2 3 4; do
  grep -Fqx "MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$slot" "$direct_persist_server_log"
  report "MELANIA_QEMU_MIXED_GPU_REMOVAL_VERIFIED=$slot"
done
report 'MELANIA_QEMU_MIXED_GPU_36_DMA_12_SHM_PASS=true'
cat "$direct_persist_server_log" "$direct_persist_client_log"
rm -f "$direct_persist_server_log" "$direct_persist_client_log"
}

# Independent physical-tablet proof for the persistent resize routes.
run_persistent_resize_probe() (
  local server=/mnt/melania-native/melania-native
  local client=/mnt/melania-native/melania-auth-resize-client
  local dir server_pid='' tail_pid='' socket='' attempt
  local transport="$1" kind
  case "$transport" in shm) kind=SHM;; dmabuf) kind=DMA;; *) fatal 'unknown_resize_transport';; esac
  [[ -x "$server" && -x "$client" ]] || fatal 'persistent_resize_real_binaries_missing'
  dir="$(mktemp -d -t melania-persistent-resize-XXXXXX)"
  trap 'if [[ -n "$server_pid" ]]; then kill -TERM "$server_pid" 2>/dev/null || true; fi
        if [[ -n "$tail_pid" ]]; then kill "$tail_pid" 2>/dev/null || true; fi
        rm -rf "$dir"' EXIT
  : > "$dir/server.log"
  : > "$dir/client.log"
  tail -q -n +1 -f -s 0.05 "$dir/server.log" "$dir/client.log" &
  tail_pid=$!
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM \
MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM \
MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
MELANIA_NATIVE_PERSISTENT_GPU_RESIZE=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  for attempt in $(seq 1 300); do
    socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log" | head -n 1)"
    [[ -n "$socket" ]] && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .1
  done
  if [[ -z "$socket" ]] ||
     ! grep -Fqx 'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true' "$dir/server.log"; then
    cat "$dir/server.log"
    fatal 'persistent_SHM_resize_server_not_ready'
  fi
  if ! env MELANIA_QEMU_AUTH_RESIZE_CLIENT=YES_QEMU_VM \
       "MELANIA_QEMU_PERSISTENT_${kind}_RESIZE_TARGET=400x254" \
       WAYLAND_DISPLAY="$socket" timeout --signal=TERM --kill-after=3s 100s \
       "$client" > "$dir/client.log" 2>&1; then
    cat "$dir/server.log" "$dir/client.log"
    fatal 'persistent_SHM_resize_client_failed'
  fi
  for attempt in $(seq 1 200); do
    grep -Fqx 'MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1' "$dir/server.log" && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .1
  done
  grep -Fqx 'MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1' "$dir/server.log" ||
    fatal 'persistent_SHM_resize_missing_role_removal'
  kill -TERM "$server_pid"
  wait "$server_pid" || fatal 'persistent_SHM_resize_rollback_failed'
  server_pid=''
  grep -Fqx "MELANIA_QEMU_PERSISTENT_${kind}_RESIZE_CLIENT_PASS=true width=400 height=254" "$dir/client.log" ||
    fatal 'persistent_SHM_resize_missing_client_completion'
  grep -Eq "^MELANIA_NATIVE_PERSISTENT_XDG_RESIZE_PRESENTED=[0-9]+ generation=[0-9]+ slot=1 serial=[0-9]+ transport=$transport x=120 y=90 w=400 h=254$" "$dir/server.log" ||
    fatal 'persistent_SHM_resize_missing_matching_KMS_result'
  for marker in \
    'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' \
    'MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_ROLLBACK_JOINED=true' \
    'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' \
    'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
    'NATIVE_SESSION_READY=false'; do
    grep -Fqx "$marker" "$dir/server.log" || fatal "persistent_SHM_resize_missing_$marker"
  done
  verify_persistent_exit_order "$dir/server.log"
  report "MELANIA_QEMU_FOCUSED_PERSISTENT_${kind}_RESIZE_PASS=true"
)

# Real GTK processes on different backends and real USB input from the
# disposable guest's QMP. This test never uses any host clipboard data.
run_native_xwayland_clipboard_probe() (
  local server=/mnt/melania-native/melania-native client=/mnt/melania-native/melania-clipboard-gtk
  local dir server_pid='' xpid='' wpid='' log_pid='' socket='' xdisplay=''
  [[ -x "$server" && -x "$client" ]] && command -v Xwayland >/dev/null ||
    fatal 'native_xwayland_probe_dependencies_missing'
  local multi="${1:-0}" second=/sys/class/drm/card0-Virtual-2
  [[ "$multi" == 0 || "$multi" == 1 || "$multi" == 2 ]] || fatal 'invalid_native_xwayland_scale_fixture'
  local -a backend=() x11_environment=()
  if [[ "$multi" != 0 ]]; then
    [[ -w "$second/status" && "$(cat "$second/enabled")" == disabled ]] ||
      fatal 'native_xwayland_virtual_second_head_not_available'
    printf '%s\n' on > "$second/status"
    # XWayland owns a private control socket. The separate readiness-only
    # experiment forbids control IPC; keep the normal live event loop here.
    backend+=(MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU)
    x11_environment+=(MELANIA_QEMU_X11_MULTIHEAD_GEOMETRY=YES_DISPOSABLE_QEMU)
    if [[ "$multi" == 2 ]]; then
      backend+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE=YES_DISPOSABLE_QEMU
        MELANIA_NATIVE_XWAYLAND_MIXED_QEMU=YES_DISPOSABLE_QEMU)
      x11_environment+=(GDK_SCALE=1)
    fi
  else
    backend+=(MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM
      MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM
      MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM
      MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM
      MELANIA_NATIVE_PERSISTENT_DIRECT_GPU=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM)
  fi
  dir="$(mktemp -d -t melania-native-xwayland-XXXXXX)"
  trap 'for pid in "$xpid" "$wpid" "$server_pid" "$log_pid"; do
          if [[ -n "$pid" ]]; then kill -TERM "$pid" 2>/dev/null || true; fi
        done; cat "$dir/server.log" "$dir/x11.log" "$dir/wayland.log"; rm -rf "$dir"' EXIT
  : > "$dir/server.log"; : > "$dir/x11.log"; : > "$dir/wayland.log"
  tail -q -n +1 -F -s 0.05 "$dir/server.log" "$dir/x11.log" "$dir/wayland.log" &
  log_pid=$!

  wait_native_marker() {
    local file="$2" expression="$3" until=$((SECONDS + $1))
    while ((SECONDS < until)); do
      grep -Eq "$expression" "$file" && return 0
      kill -0 "$server_pid" 2>/dev/null || break
      sleep .10
    done
    fatal "native_XWayland_marker_missing: $expression"
  }

  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
  MELANIA_NATIVE_PERSISTENT_GPU_RESIZE=YES_QEMU_VM \
  MELANIA_NATIVE_XWAYLAND=YES_QEMU_VM \
  MELANIA_NATIVE_XWAYLAND_WIRE_TEST=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
    env "${backend[@]}" "$server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  wait_native_marker 45 "$dir/server.log" '^MELANIA_NATIVE_XWAYLAND_READY DISPLAY=:[0-9]+$'
  wait_native_marker 15 "$dir/server.log" '^MELANIA_NATIVE_WAYLAND_SOCKET_READY=[[:alnum:]-]+$'
  xdisplay="$(sed -n 's/^MELANIA_NATIVE_XWAYLAND_READY DISPLAY=//p' "$dir/server.log")"
  socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log")"
  [[ "$xdisplay" =~ ^:[0-9]+$ && -S "$XDG_RUNTIME_DIR/$socket" ]] ||
    fatal 'native_xwayland_guest_sockets_missing'
  GTK_A11Y=none GSK_RENDERER=cairo GDK_BACKEND=x11 DISPLAY="$xdisplay" \
    env "${x11_environment[@]}" timeout --signal=TERM --kill-after=3s 150s "$client" X11 > "$dir/x11.log" 2>&1 &
  xpid=$!
  wait_native_marker 35 "$dir/server.log" '^MELANIA_NATIVE_XWAYLAND_ROOT_ASSOCIATED=true$'
  wait_native_marker 25 "$dir/server.log" '^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=1 generation=[1-9][0-9]*$'
  GTK_A11Y=none GSK_RENDERER=cairo GDK_BACKEND=wayland WAYLAND_DISPLAY="$socket" \
    timeout --signal=TERM --kill-after=3s 120s "$client" WAYLAND > "$dir/wayland.log" 2>&1 &
  wpid=$!
  wait_native_marker 30 "$dir/wayland.log" '^MELANIA_QEMU_CLIP_WAYLAND_CLIENT_READY=true$'
  wait_native_marker 25 "$dir/server.log" '^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=2 generation=[1-9][0-9]*$'
  if [[ "$multi" != 0 ]]; then
    report 'MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_WINDOWS_READY=true'
    if [[ "$multi" == 2 ]]; then
      grep -Fxq 'MELANIA_NATIVE_XWAYLAND_MIXED_COHORT=120,180' "$dir/server.log" &&
        grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_INTERACTION_VIEWPORT=1963x512' "$dir/server.log" &&
        grep -Eq '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=[1-9][0-9]* size=1024x768 refresh_millihz=60004$' "$dir/server.log" ||
        fatal 'native_xwayland_mixed_layout_or_raw_kernel_timing_missing'
      report 'MELANIA_QEMU_NATIVE_XWAYLAND_MIXED_LAYOUT=1963x512'
    fi
  else
    report 'MELANIA_QEMU_NATIVE_XWAYLAND_TWO_WINDOWS_READY=true'
  fi
  wait "$xpid" || fatal 'native_xwayland_gtk_client_failed'
  xpid=''
  wait "$wpid" || fatal 'native_wayland_gtk_client_failed'
  wpid=''
  wait_native_marker 15 "$dir/server.log" '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=2$'
  kill -TERM "$server_pid"
  wait "$server_pid" || fatal 'native_xwayland_seat_shutdown_failed'
  server_pid=''
  grep -Fxq 'MELANIA_QEMU_CLIP_X11_PEER_BYTES_VERIFIED=true' "$dir/x11.log" &&
    grep -Fxq 'MELANIA_QEMU_CLIP_WAYLAND_PEER_BYTES_VERIFIED=true' "$dir/wayland.log" &&
    grep -Fxq 'MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1' "$dir/server.log" ||
    fatal 'native_xwayland_bidirectional_bytes_or_role_removal_missing'
  verify_persistent_exit_order "$dir/server.log"
  if [[ "$multi" != 0 ]]; then
    grep -Fxq 'MELANIA_NATIVE_XWAYLAND_GPU_BUFFER_QUEUED=shm root=true' "$dir/server.log" &&
      grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2' "$dir/server.log" &&
      grep -Fxq 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true' "$dir/server.log" ||
      fatal 'native_xwayland_multihead_missing_two_head_or_shm_evidence'
    [[ "$(cat "$second/enabled")" == disabled ]] || fatal 'native_xwayland_secondary_not_rolled_back'
    printf '%s\n' detect > "$second/status"
    report 'MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_MULTIHEAD_PASS=true'
    if [[ "$multi" == 2 ]]; then
      report 'MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_MIXED_PASS=true'
    fi
  else
    report 'MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_CLIPBOARD_PASS=true'
  fi
)

# Stage105c: prepare on the active VT, then genuinely switch away/back
# while keeping the same SHM client and its xdg_toplevel alive. This does
# not certify GPU removal or arbitrary in-flight VT loss. The separate
# idle-loss variant exercises real libseat disable with no prepare signal.
run_prepared_vt_probe() (
  local vt_mode="${1:-prepared}" opt_in
  local client_opt_in=YES_DISPOSABLE_QEMU
  local -a scene_env=() client_env=()
  local pair='MELANIA_RUST_DUAL_IDLE_VT_SHM_PAIR'
  local old_pair fresh_pair
  local two_roles=0
  case "$vt_mode" in
    prepared) opt_in=YES_DISPOSABLE_QEMU ;;
    idle-loss) opt_in=IDLE_LOSS_DISPOSABLE_QEMU ;;
    dual-idle-loss)
      opt_in=DUAL_IDLE_LOSS_DISPOSABLE_QEMU
      client_opt_in=$opt_in
      scene_env=(MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM) ;;
    gbm-shm-idle-loss)
      opt_in=GBM_SHM_IDLE_LOSS_DISPOSABLE_QEMU
      client_opt_in=DUAL_IDLE_LOSS_DISPOSABLE_QEMU
      pair='MELANIA_NATIVE_GBM_SHM_VT_PAIR'
      scene_env=(MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM
        MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU) ;;
    direct-shm-idle-loss)
      opt_in=DIRECT_SHM_IDLE_LOSS_DISPOSABLE_QEMU
      client_opt_in=DUAL_IDLE_LOSS_DISPOSABLE_QEMU
      client_env=(MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM)
      scene_env=(MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM
        MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU
        MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU) ;;
    pending-loss)
      opt_in=PENDING_LOSS_DISPOSABLE_QEMU
      client_opt_in=$opt_in ;;
    *) fatal 'unknown_QEMU_VT_case' ;;
  esac
  local continuous_server=/mnt/melania-native/melania-native
  local continuous_client=/mnt/melania-native/melania-continuous-client
  old_pair="${pair}=2"
  fresh_pair="${pair}=1"
  case "$vt_mode" in
    dual-idle-loss|gbm-shm-idle-loss|direct-shm-idle-loss)
      two_roles=1
      continuous_client=/mnt/melania-native/melania-two-continuous-client ;;
  esac
  if [[ "$vt_mode" == direct-shm-idle-loss ]]; then
    old_pair='MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true'
    fresh_pair='MELANIA_NATIVE_DIRECT_SHM_VT_GPU_REPLAY_PAIR_VISIBLE=true'
  fi
  [[ -x "$continuous_server" && -x "$continuous_client" ]] ||
    fatal 'prepared_vt_real_binaries_missing'
  dir="$(mktemp -d -t melania-kms-vt-XXXXXX)"
  server_pid='' client_pid='' left_vt=0
  gate=/run/melania-native-qemu/prepared-vt-continue
  switch_prepared_vt() {
    timeout --signal=TERM --kill-after=2s 8s python3 \
      /mnt/melania-native/melania-vt-guest.py --prepared-test-switch "$1"
  }
  cleanup_prepared_vt() {
    if (( left_vt )); then switch_prepared_vt 1 || true; fi
    for pid in "$client_pid" "$server_pid"; do
      [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true
    done
    cat "$dir/server.log" "$dir/client.log" 2>/dev/null || true
    rm -f "$gate"
    rm -rf "$dir"
  }
  trap cleanup_prepared_vt EXIT
  rm -f "$gate"
  await_prepared() {
    for attempt in $(seq 1 400); do
      grep -Eq "$2" "$dir/$1.log" && return 0
      kill -0 "$server_pid" 2>/dev/null || return 1
      sleep .025
    done
    return 1
  }
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PREPARED_VT="$opt_in" \
    env "${scene_env[@]}" "$continuous_server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  await_prepared server '^MELANIA_NATIVE_WAYLAND_SOCKET_READY=.+$' ||
    fatal 'prepared_vt_server_not_ready'
  socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log" | head -n 1)"
  MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=12 \
  MELANIA_QEMU_PREPARED_VT_CLIENT="$client_opt_in" \
  MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
  WAYLAND_DISPLAY="$socket" \
    env "${client_env[@]}" timeout --signal=TERM --kill-after=2s 70s "$continuous_client" > "$dir/client.log" 2>&1 &
  client_pid=$!
  if (( two_roles )); then
    await_prepared client '^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 window=B$' ||
      fatal 'dual_idle_vt_initial_two_client_callbacks_missing'
    await_prepared server "^${old_pair}$" ||
      fatal 'dual_idle_vt_initial_pair_not_on_scanout'
    if grep -Fqx 'MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 window=A' "$dir/client.log"; then
      fatal 'dual_idle_vt_client_not_quiescent'
    fi
  else
    await_prepared client '^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=1$' ||
      fatal 'prepared_vt_missing_initial_client_scanout'
  fi
  if [[ "$vt_mode" == prepared ]]; then
    kill -USR1 "$server_pid"
    await_prepared server '^MELANIA_NATIVE_PREPARED_VT_ROLLBACK_RELEASED=true$' ||
      fatal 'prepared_vt_rollback_did_not_finish_on_original_vt'
  elif [[ "$vt_mode" == pending-loss ]]; then
    await_prepared server '^MELANIA_RUST_PENDING_VT_ACK_HELD=true$' ||
      fatal 'pending_vt_missing_old_irrevocable_kernel_scanout'
    if grep -Fqx 'MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=2' "$dir/client.log"; then
      fatal 'pending_vt_old_client_callback_not_held'
    fi
  fi
  left_vt=1
  switch_prepared_vt 2 || fatal 'prepared_vt_kernel_switch_away_failed'
  if [[ "$vt_mode" == prepared ]]; then
    await_prepared server '^MELANIA_NATIVE_PREPARED_VT_PAUSE_OBSERVED=true$' ||
      fatal 'prepared_vt_no_libseat_disable'
  elif [[ "$vt_mode" == pending-loss ]]; then
    await_prepared server '^MELANIA_NATIVE_PENDING_VT_LOST_MASTER_AND_RELEASED=true$' ||
      fatal 'pending_vt_no_real_master_loss_and_release'
  else
    await_prepared server '^MELANIA_NATIVE_IDLE_VT_LOST_MASTER_AND_RELEASED=true$' ||
      fatal 'idle_vt_no_real_master_loss_and_release'
  fi
  if grep -Fqx 'MELANIA_NATIVE_PREPARED_VT_FRESH_ROUTE_VERIFIED=true' "$dir/server.log"; then
    fatal 'prepared_vt_reacquired_before_switch_back'
  fi
  switch_prepared_vt 1 || fatal 'prepared_vt_kernel_switch_back_failed'
  left_vt=0
  await_prepared server '^MELANIA_NATIVE_PREPARED_VT_RETAINED_SCANOUT=true$' ||
    fatal 'prepared_vt_retained_scene_did_not_reach_new_crtc'
  if (( two_roles )); then
    await_prepared server '^MELANIA_NATIVE_DUAL_IDLE_VT_RETAINED_XDG_ROLES=2$' ||
      fatal 'dual_idle_vt_retained_roles_missing'
    grep -Fqx "$fresh_pair" "$dir/server.log" ||
      fatal 'dual_idle_vt_retained_pair_not_in_first_fresh_scanout'
  elif [[ "$vt_mode" == pending-loss ]]; then
    await_prepared client '^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=2$' ||
      fatal 'pending_vt_client_callback_not_replayed_after_fresh_scanout'
  fi
  : > "$gate"
  wait "$client_pid" || fatal 'prepared_vt_original_wayland_client_disconnected'
  client_pid=''
  if (( two_roles )); then
    for i in $(seq 1 12); do
      window=A
      (( i%2==1 )) || window=B
      [[ $(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=$i window=$window" "$dir/client.log") == 1 ]] ||
        fatal "dual_idle_vt_missing_unique_client_callback_$i"
    done
    grep -Fqx 'MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_12_FRAMES_PASS=true' "$dir/client.log" ||
      fatal 'dual_idle_vt_clients_failed_to_continue'
  else
    grep -Fqx 'MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=2' "$dir/client.log" &&
      grep -Fqx 'MELANIA_NATIVE_CONTINUOUS_CLIENT_12_FRAMES_PASS=true' "$dir/client.log" ||
      fatal 'prepared_vt_missing_post_switch_client_frame_done'
  fi
  if [[ "$vt_mode" == direct-shm-idle-loss ]]; then
    grep -Fqx 'MELANIA_QEMU_DIRECT_SHM_CLIENT_NO_DMABUF=true' "$dir/client.log" ||
      fatal 'direct_shm_vt_advertised_dma_global'
    for i in 1 2; do
      await_prepared server "^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=$i$" ||
        fatal "direct_shm_vt_missing_role_retirement_$i"
    done
  fi
  kill -TERM "$server_pid"
  wait "$server_pid" || fatal 'prepared_vt_final_rollback_failed'
  server_pid=''
  verify_persistent_exit_order "$dir/server.log"
  awk -v mode="$vt_mode" '
    /^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=1 / {a=NR}
    /^MELANIA_NATIVE_PREPARED_VT_ROLLBACK_RELEASED=true$/ {b=NR}
    /^MELANIA_NATIVE_PREPARED_VT_PAUSE_OBSERVED=true$/ {p=NR}
    /^MELANIA_NATIVE_IDLE_VT_PAUSE_OBSERVED=true$/ {s=NR}
    /^MELANIA_NATIVE_IDLE_VT_LOST_MASTER_AND_RELEASED=true$/ {l=NR}
    /^MELANIA_RUST_KMS_VBLANK_EVENT_ACK=2$/ && !k {k=NR}
    /^MELANIA_RUST_PENDING_VT_ACK_HELD=true$/ {h=NR}
    /^MELANIA_RUST_PENDING_VT_ACK_CANCELED=true$/ {x=NR}
    /^MELANIA_NATIVE_PENDING_VT_PAUSE_OBSERVED=true$/ {t=NR}
    /^MELANIA_NATIVE_PENDING_VT_LOST_MASTER_AND_RELEASED=true$/ {d=NR}
    /^MELANIA_RUST_KMS_RESTORE_VERIFIED=true$/ && !o {o=NR}
    /^MELANIA_NATIVE_PREPARED_VT_FRESH_ROUTE_VERIFIED=true$/ {f=NR}
    /^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=2 / {r=NR; ack2++}
    /^MELANIA_NATIVE_PREPARED_VT_RETAINED_SCANOUT=true$/ {v=NR}
    /^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=3 / {c=NR; ack3++}
    /^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=4 / {post=NR}
    /^MELANIA_(RUST_DUAL_IDLE_VT_SHM|NATIVE_GBM_SHM_VT)_PAIR=2$/ {old_pair=NR; old_pairs++}
    /^MELANIA_(RUST_DUAL_IDLE_VT_SHM|NATIVE_GBM_SHM_VT)_PAIR=1$/ {fresh_pair=NR; fresh_pairs++}
    /^MELANIA_NATIVE_GPU_WAYLAND_KMS_READY=true$/ {if (!gpu_first) gpu_first=NR; gpu_ready=NR; gpu_count++}
    /^MELANIA_NATIVE_GBM_SHM_VT_LOST_MASTER_AND_RELEASED=true$/ {gpu_lost=NR}
    /^MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true$/ {old_pair=NR; old_pairs++}
    /^MELANIA_NATIVE_DIRECT_SHM_VT_GPU_REPLAY_PAIR_VISIBLE=true$/ {fresh_pair=NR; fresh_pairs++}
    /^MELANIA_NATIVE_DIRECT_SHM_VT_LOST_MASTER_AND_RETAINED_PLAN=true$/ {gpu_lost=NR}
    /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2$/ && !gpu_old_ack {gpu_old_ack=NR}
    /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=1$/ && gpu_count==2 {gpu_new_ack=NR}
    /^MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true$/ {gpu_restored=NR}
    /^MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true$/ {gpu_clean=NR}
    /^MELANIA_NATIVE_FRESH_VT_LOCAL_DMABUF_IMPORT=true formats=[1-9][0-9]*$/ {fresh_import=NR; fresh_imports++}
    /^MELANIA_NATIVE_DUAL_IDLE_VT_RETAINED_XDG_ROLES=2$/ {roles=NR}
    END {
      positive=(mode=="prepared" && !s && !l && a<o && o<b && b<p && p<f)
      lost=(mode=="idle-loss" && !b && !p && a<s && s<l && l<f && c<o)
      pending=(mode=="pending-loss" && !b && !p && !s && !l && a<k && k<h && h<t && t<x && x<d && d<f && c<o)
      if (mode=="gbm-shm-idle-loss" || mode=="direct-shm-idle-loss")
        exit !(a && !b && !p && gpu_count==2 && old_pairs==1 && fresh_pairs==1 && ack2==1 && ack3==1 &&
               gpu_first<a && a<old_pair && old_pair<gpu_old_ack && gpu_old_ack<r &&
               r<s && s<gpu_lost && gpu_lost<l && l<f && l<gpu_ready && f<fresh_pair &&
               gpu_ready<fresh_pair && fresh_pair<gpu_new_ack && gpu_new_ack<c &&
               c<v && v<roles && roles<post && post<gpu_restored && gpu_restored<gpu_clean &&
               ((mode=="direct-shm-idle-loss" && fresh_imports==1 && c<fresh_import && fresh_import<v) ||
                (mode=="gbm-shm-idle-loss" && !fresh_import)))
      if (mode=="dual-idle-loss")
        exit !(a && !b && !p && old_pairs==1 && fresh_pairs==1 && ack2==1 && ack3==1 &&
               a<old_pair && old_pair<r && r<s && s<l && l<f && f<fresh_pair &&
               fresh_pair<c && c<v && v<roles && roles<post && post<o)
      exit !(a && (positive || lost || pending) && ack2==1 && f<r && r<v && v<c)
    }
  ' "$dir/server.log" || fatal 'VT_kernel_and_client_receipts_out_of_order'
  if [[ "$vt_mode" == prepared ]]; then
    report 'MELANIA_QEMU_PREPARED_VT_SHM_ROUNDTRIP_PASS=true'
  elif [[ "$vt_mode" == direct-shm-idle-loss ]]; then
    report 'MELANIA_QEMU_DIRECT_SHM_IDLE_VT_ROUNDTRIP_PASS=true'
  elif [[ "$vt_mode" == gbm-shm-idle-loss ]]; then
    report 'MELANIA_QEMU_GBM_SHM_IDLE_VT_ROUNDTRIP_PASS=true'
  elif [[ "$vt_mode" == dual-idle-loss ]]; then
    report 'MELANIA_QEMU_DUAL_IDLE_VT_SHM_ROUNDTRIP_PASS=true'
  elif [[ "$vt_mode" == pending-loss ]]; then
    report 'MELANIA_QEMU_PENDING_VT_SHM_ROUNDTRIP_PASS=true'
  else
    report 'MELANIA_QEMU_IDLE_VT_SHM_ROUNDTRIP_PASS=true'
  fi
)


# QEMU 8.2 only advertises output 0 by default on a headless virtio-gpu.
# Force the test connector inside the disposable guest; the kernel and
# compositor must still create two independent active CRTC routes.
probe_two_head_private_mode() {
  python3 - "$1" "$2" "${3:-}" <<'PY_DUAL_PREVIEW'
import errno
import os
import re
import socket
import stat
import sys
import time
from pathlib import Path

log = Path(sys.argv[1])
kind = sys.argv[2]
if kind not in {"live", "live-unplug", "live-rotated-unplug", "live-translated-revert", "live-revert", "live-keep", "console"}:
    raise RuntimeError("invalid test probe scope")
is_live = kind != "console"


def wait_for(pattern, source=log):
    until = time.monotonic() + 10
    while time.monotonic() < until:
        match = re.search(pattern, source.read_text(errors="replace") if source.is_file() else "", re.MULTILINE)
        if match:
            return match
        time.sleep(0.05)
    raise RuntimeError(f"missing live display preview evidence: {pattern}")


socket_label = ("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SOCKET"
                if is_live else "MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET")
path = Path(wait_for(fr"^{socket_label}=(.+)$")[1])
runtime = Path(os.environ["XDG_RUNTIME_DIR"])
metadata = path.lstat()
directory = runtime.lstat()
if (not path.is_absolute() or path.parent != runtime
        or not stat.S_ISDIR(directory.st_mode) or stat.S_IMODE(directory.st_mode) != 0o700
        or directory.st_uid != os.geteuid() or metadata.st_uid != directory.st_uid
        or not stat.S_ISSOCK(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o600):
    raise RuntimeError("expected the private native display socket")


def request(text, allow_closed=False):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(2)
        peer.connect(str(path))
        peer.sendall(text.encode("ascii"))
        peer.shutdown(socket.SHUT_WR)
        with peer.makefile("rb") as stream:
            reply = stream.read(81)
    if allow_closed and not reply:
        return None
    if len(reply) > 80 or not reply.endswith(b"\n") or reply.count(b"\n") != 1:
        raise RuntimeError("malformed display socket response")
    return reply.decode("ascii").strip()


if request("MODE STATUS\n") != "MODE IDLE":
    raise RuntimeError("catalog socket must report a usable idle status before a preview")
if request("MODE KEEP 1\n") != "MODE REJECTED":
    raise RuntimeError("idle display cannot accept a decision")
catalog = request("DISP LIST\n").split()
if catalog[:2] != ["DISP", "CATALOG"] or len(catalog) != 4 or int(catalog[3]) != 2:
    raise RuntimeError("catalog did not report two acquired outputs")
revision = int(catalog[2])


def read_mode(connector, index):
    items = request(f"DISP MODE {revision} {connector} {index}\n").split()
    if len(items) != 8 or items[:2] != ["DISP", "MODE"] or list(map(int, items[2:5])) != [revision, connector, index]:
        raise RuntimeError("catalog changed while reading a mode")
    return tuple(map(int, items[5:]))


primary = None
secondary = None
rotate_removed = kind == "live-rotated-unplug"
translated_revert = kind == "live-translated-revert"
right_half_turn = rotate_removed or translated_revert
for index in range(2):
    row = request(f"DISP HEAD {revision} {index}\n").split()
    if len(row) != 7 or row[:2] != ["DISP", "HEAD"] or int(row[2]) != revision:
        raise RuntimeError("catalog changed while reading an output")
    connector, current, count, orientations = map(int, row[3:])
    if not 0 <= current < count <= 128:
        raise RuntimeError("invalid active display catalog")
    timing = read_mode(connector, current)
    if timing[:2] == (1280, 800):
        if primary is not None or orientations != 1 or (right_half_turn and timing[2] != 74994):
            raise RuntimeError("primary output was ambiguous")
        primary = connector, current, count
    elif right_half_turn:
        if secondary is not None or orientations != 5 or timing != (1024, 768, 60004):
            raise RuntimeError("right output did not advertise only its known 0 and 180 degree modes")
        secondary = connector, current
    elif orientations != 1:
        raise RuntimeError("unexpected orientation-capable display in ordinary fixture")
if primary is None:
    raise RuntimeError("catalog did not report the actual primary timing")
if right_half_turn:
    if secondary is None:
        raise RuntimeError("display catalog did not offer the exact independent half-turn cohort")
    if request(f"DISP ORIENTATION {revision} {secondary[0]}\n") != f"DISP ORIENTATION {revision} {secondary[0]} 0":
        raise RuntimeError("secondary output was not initially normal")
    if request(f"DISP TRY {revision} {primary[0]} {primary[1]} 180\n") != "DISP REJECTED":
        raise RuntimeError("left output unexpectedly admitted rotation")
    if request(f"DISP TRY {revision} {secondary[0]} {secondary[1]} 0\n") != "DISP REJECTED":
        raise RuntimeError("no-op rotation unexpectedly admitted")
    wait_for(r"^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=4 window=B$", Path(sys.argv[3]))
    connector, candidate = secondary
    angle = 180
else:
    connector, _, count = primary
    labels = [(index, read_mode(connector, index)) for index in range(count)]
    candidate = min((rate, index) for index, (width, height, rate) in labels if (width, height) == (1024, 768))[1]
    angle = 0
if request(f"DISP TRY {revision+1} {connector} {candidate} {angle}\n") != "DISP REJECTED":
    raise RuntimeError("stale revision accepted")
if request(f"DISP TRY {revision} {connector} {candidate} {angle}\n") != "DISP QUEUED":
    raise RuntimeError("verified user choice was not queued")
wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_CRTCS=2$" if is_live
         else r"^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_VISIBLE outputs=2 timeout_seconds=50$")


def status():
    answer = request("MODE STATUS\n").split()
    if answer[:2] != ["MODE", "PREVIEW"] or len(answer) != 4:
        raise RuntimeError("verified KMS preview did not publish its deadline")
    return tuple(map(int, answer[2:]))


generation, first = status()
if request("DISP LIST\n") != "DISP REJECTED":
    raise RuntimeError("an unsettled preview must not advertise its stale catalog")
if request(f"DISP TRY {revision} {connector} {candidate} {angle}\n") != "DISP REJECTED":
    raise RuntimeError("a second modeset cannot share a live preview")
if request(f"MODE KEEP {generation+1}\n") != "MODE REJECTED":
    raise RuntimeError("unrelated preview generation accepted")
time.sleep(0.35)
new_generation, second = status()
if not (0 < second < first <= 50_000 and generation > 0 and generation == new_generation):
    raise RuntimeError("reconnected client did not see the same decreasing deadline")
if kind in {"live-unplug", "live-rotated-unplug"}:
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2$")
    wait_for(r"^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=10 window=B$", Path(sys.argv[3]))
    if rotate_removed:
        front = wait_for(fr"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRONT connector={connector} fb=([1-9][0-9]*) orientation=Degrees180$")
        prior = wait_for(fr"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_KERNEL connector={connector} crtc=([1-9][0-9]*) fb={front[1]} plane=Normal$")
        # Read the drawing, flip and cohort markers from one immutable
        # snapshot. Do not satisfy frame 10 with an older use of its FB.
        trace = log.read_text(errors="replace")
        drawn = re.search(fr"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRAME sequence=10 connector={connector} fb=([1-9][0-9]*) orientation=Degrees180$", trace, re.MULTILINE)
        if drawn is None or drawn.start() <= prior.end():
            raise RuntimeError("no rotated B10 paint after the original live CRTC receipt")
        cohort = trace[drawn.end():].split("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 ", 1)
        if len(cohort) != 2 or not re.search(
            fr"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_FRAME_FLIP connector={connector} crtc={prior[1]} fb={drawn[1]}$",
            cohort[0], re.MULTILINE,
        ):
            raise RuntimeError("rotated B10 lacked its corresponding ordered right-head flip")
        wait_for(r"^MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=180 before_frame=5$", Path(sys.argv[3]))
        print("MELANIA_QEMU_PREVIEW_ROTATED_RIGHT_PRESENT_BEFORE_LOSS=true", flush=True)
    live_gen, remaining = status()
    if live_gen != generation or not 0 < remaining <= 50_000:
        raise RuntimeError("no live preview when preparing virtual disconnect")
    drm = Path("/sys/class/drm")
    device = drm / "card0/device"
    drivers = [device / "driver", *device.glob("virtio*/driver")]
    first, second = (drm / f"card0-Virtual-{i}" for i in (1, 2))
    if os.geteuid() != 0 or not any(p.is_symlink() and p.resolve().name == "virtio_gpu" for p in drivers):
        raise RuntimeError("refusing loss injection without isolated virtio DRM")
    if any((p / "status").read_text().strip() != "connected" or
           (p / "enabled").read_text().strip() != "enabled" for p in (first, second)):
        raise RuntimeError("both virtual outputs must be active before loss")
    (second / "status").write_text("off\n")
    if (second / "status").read_text().strip() != "disconnected" or (first / "status").read_text().strip() != "connected":
        raise RuntimeError("did not isolate the named virtual connector loss")
    try:
        decision = request(f"MODE KEEP {generation}\n", allow_closed=True)
    except OSError as error:
        if error.errno not in (errno.ENOENT, errno.ECONNREFUSED, errno.ECONNRESET, errno.EPIPE):
            raise
        decision = None
    if decision not in (None, "MODE REJECTED"):
        raise RuntimeError(f"obsolete preview was not rejected: {decision}")
    print("MELANIA_QEMU_PREVIEW_UNPLUG_DECISION=" +
          ("endpoint-closed" if decision is None else "rejected"), flush=True)
    sys.exit(0)
if translated_revert:
    client = Path(sys.argv[3])
    first_output, second_output = (Path(f"/sys/class/drm/card0-Virtual-{i}") for i in (1, 2))

    def held_connected_pair():
        for output in (first_output, second_output):
            if ((output / "status").read_text().strip() != "connected"
                    or (output / "enabled").read_text().strip() != "enabled"):
                raise RuntimeError("translated preview must retain both connected active virtual outputs")

    def frame_route(trace, sequence, connector):
        rows = re.findall(fr"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={sequence} "
                          fr"generation=[1-9][0-9]* connector={connector} crtc=([1-9][0-9]*) "
                          r"fb=([1-9][0-9]*)$", trace, re.MULTILINE)
        if len(rows) != 1:
            raise RuntimeError(f"missing unique actual translated frame route {sequence}/{connector}")
        return rows[0][0]

    if generation != revision:
        raise RuntimeError("translated preview changed the original admitted catalog revision")
    held_connected_pair()
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2$")
    wait_for(r"^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=10 window=B$", client)
    client_trace = client.read_text(errors="replace")
    a9 = client_trace.find("MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=9 window=A\n")
    fresh = client_trace.find("MELANIA_QEMU_TRANSLATED_ORIGINAL_PAIR_FRESH=true\n")
    b10 = client_trace.find("MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=10 window=B\n")
    if not 0 <= a9 < fresh < b10:
        raise RuntimeError("translated pair was not proved by the real A9/B10 client receipts")
    # Keep is tested after both candidate buffers: the ordinary lane could
    # now accept it, but the translated private lane must still refuse it.
    if request(f"MODE KEEP {generation}\n") != "MODE REJECTED":
        raise RuntimeError("translated preview unexpectedly allowed Keep")
    if request(f"MODE REVERT {generation+1}\n") != "MODE REJECTED":
        raise RuntimeError("translated preview accepted a foreign Revert revision")
    active_generation, remaining = status()
    if active_generation != generation or not 0 < remaining <= second <= 50_000:
        raise RuntimeError("translated preview lost the same live revision before Revert")
    if request(f"MODE REVERT {generation}\n") != "MODE OK":
        raise RuntimeError("translated same-revision Revert was not accepted")
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_MANUAL_REVERT_MS=[1-9][0-9]*$")
    wait_for(r"^MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=0 before_frame=11$", client)
    wait_for(r"^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=12 window=B$", client)
    held_connected_pair()
    trace = log.read_text(errors="replace")
    original = {str(primary[0]): frame_route(trace, 3, primary[0]),
                str(secondary[0]): frame_route(trace, 4, secondary[0])}
    final = {str(primary[0]): frame_route(trace, 11, primary[0]),
             str(secondary[0]): frame_route(trace, 12, secondary[0])}
    candidate_rows = re.findall(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_FRAME_FLIP "
                                r"connector=([1-9][0-9]*) crtc=([1-9][0-9]*) fb=[1-9][0-9]*$",
                                trace, re.MULTILINE)
    if (original != final or len(set(original.values())) != 2 or len(candidate_rows) != 12
            or any(candidate_rows.count((connector, crtc)) != 6 for connector, crtc in original.items())):
        raise RuntimeError("translated candidate or restored originals changed physical CRTC routes")
    print(f"MELANIA_QEMU_TRANSLATED_REVERT_SAME_REVISION={generation}", flush=True)
    print("MELANIA_QEMU_TRANSLATED_PHYSICAL_PAIR_HELD=true", flush=True)
    print("MELANIA_QEMU_XDG_LIVE_MODE_MANUAL_REVERT_PASS=true", flush=True)
if kind == "live-revert":
    if request(f"MODE REVERT {generation+1}\n") != "MODE REJECTED":
        raise RuntimeError("stale revert generation accepted")
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2$")
    if request(f"MODE REVERT {generation}\n") != "MODE OK":
        raise RuntimeError("current same-UID revert request was not accepted")
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_MANUAL_REVERT_MS=\d+$")
    print("MELANIA_QEMU_XDG_LIVE_MODE_MANUAL_REVERT_PASS=true", flush=True)
if kind == "live-keep":
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2$")
    if request(f"MODE KEEP {generation}\n") != "MODE OK":
        raise RuntimeError("current same-UID keep request was not accepted")
    wait_for(r"^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2$")
    if request("MODE STATUS\n") != "MODE IDLE":
        raise RuntimeError("an idle confirmed preview still reported its old deadline")
    if any(request(f"MODE {verb} {generation}\n") != "MODE REJECTED"
           for verb in ("KEEP", "REVERT")):
        raise RuntimeError("confirmed mode accepted a repeated or opposed decision")
    if request("MODE STATUS\n") != "MODE IDLE":
        raise RuntimeError("a replay reopened the confirmed preview")
    print("MELANIA_QEMU_XDG_LIVE_MODE_KEEP_IDLE_REPLAY_REJECTED=true", flush=True)
    print("MELANIA_QEMU_XDG_LIVE_MODE_MANUAL_KEEP_PASS=true", flush=True)
print(("MELANIA_QEMU_XDG_LIVE_MODE_PRIVATE_IPC_PASS" if is_live
       else "MELANIA_QEMU_TWO_OUTPUT_PREVIEW_PRIVATE_IPC_PASS") + "=true", flush=True)
PY_DUAL_PREVIEW
}


# Host these real Settings widgets in Xvfb; no third toplevel is added to
# the native worker and the test never substitutes an emulated display IPC.
probe_two_head_gtk_mode() {
  local log="$1" side="$2" receipt="$3" late="$4" idle="$5" portrait="${6:-no}" endpoint='' binary=/mnt/melania-native/melania-gtk-display-fixture
  local -a portrait_env=()
  if [[ "$portrait" != no ]]; then portrait_env=(MELANIA_QEMU_LIVE_PORTRAIT_DEGREES="$portrait"); fi
  [[ -x "$binary" ]] || fatal 'gtk_display_fixture_binary_missing'
  for _ in $(seq 1 400); do
    endpoint="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SOCKET=//p' "$log" | head -n 1)"
    [[ -n "$endpoint" ]] && break
    sleep .05
  done
  [[ -n "$endpoint" && -S "$endpoint" ]] || fatal 'gtk_display_fixture_endpoint_missing'
  local gui_budget=30s
  if [[ ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) ]]; then gui_budget=42s; fi
  local -a gui_runner=(timeout --signal=TERM --kill-after=3s "$gui_budget" xvfb-run -a "$binary")
  if [[ "$late" == HALF_TURN_EXPIRES ]]; then
    # The 50-second deadline belongs to the compositor, not this watchdog.
    # A guest took 72.24s to pass all GTK assertions; the old 75s wrapper
    # also charged Xvfb startup and cleanup, then returned 124. Give the
    # fixture 50s + 27s for GTK/preview admission + its 8s settle block.
    # Separately bound Xvfb startup and teardown. Keep the inner process
    # in the outside watchdog's group so a hang cannot leave it behind.
    gui_runner=(timeout --signal=TERM --kill-after=3s 105s xvfb-run -a
      timeout --foreground --signal=TERM --kill-after=3s 85s "$binary")
  elif [[ "$late" == HALF_TURN_KEEP || ( "$side" == half-turn && "$late" == REARM_AFTER_REVERT ) ]]; then
    # Actual KMS decisions and the 50-second product deadline are checked
    # independently. Bound the GTK process separately from Xvfb start/exit:
    # VM #634 completed Revert but the 30s combined wrapper killed the UI
    # before it could verify the restored catalogue revision.
    gui_runner=(timeout --signal=TERM --kill-after=3s 65s xvfb-run -a
      timeout --foreground --signal=TERM --kill-after=3s 45s "$binary")
  fi
  MELANIA_DISPLAY_PREVIEW_SOCKET="$endpoint" MELANIA_QEMU_GTK_DISPLAY_FIXTURE=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_GTK_DISPLAY_SERVER_LOG="$log" MELANIA_QEMU_GTK_DISPLAY_FIXTURE_OUTPUT="$side" \
  MELANIA_QEMU_SECONDARY_CHOICE_FILE="$receipt" MELANIA_QEMU_LATE_PREVIEW="$late" \
  MELANIA_QEMU_IDLE_CATALOG="$idle" GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo \
    env "${portrait_env[@]}" "${gui_runner[@]}" --ignored --exact \
      qemu_display_fixture::gtk_settings_keeps_live_native_display --nocapture
}

run_gtk_display_probe() (
  local side="$1" late="${2:-no}" idle="${3:-no}" choice=2 mixed="${4:-0}" portrait="${5:-no}"
  local first=/sys/class/drm/card0-Virtual-1 second=/sys/class/drm/card0-Virtual-2
  [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'gtk_display_fixture_one_head_baseline_missing'
  trap 'printf "%s\n" detect > "$second/status" || true' EXIT
  printf '%s\n' on > "$second/status"
  [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'gtk_display_fixture_second_virtual_output_missing'
  if [[ "$idle" == YES_DISPOSABLE_QEMU ]]; then choice=0; fi
  if [[ "$late" == REARM_AFTER_REVERT ]]; then choice=1; fi
  if [[ "$late" == HALF_TURN_EXPIRES ]]; then choice=0; fi
  run_native_xdg_multihead_shm_probe "$mixed" "$choice" gtk "$side" "$late" "$idle" no "$portrait"
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'gtk_display_fixture_console_not_restored'
  printf '%s\n' detect > "$second/status"
  [[ "$(cat "$second/status")" == disconnected ]] || fatal 'gtk_display_fixture_connector_not_restored'
  report "MELANIA_QEMU_GTK_NATIVE_DISPLAY_HEAD_PASS=$side"
  if [[ "$late" == YES_DISPOSABLE_QEMU || "$late" == REARM_AFTER_REVERT || ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) ||
        "$late" == HALF_TURN_KEEP || "$late" == HALF_TURN_EXPIRES ]]; then
    report 'MELANIA_QEMU_GTK_NATIVE_BOUNDARY_PREVIEW_PASS=true'
  fi
  if [[ "$late" == REARM_AFTER_REVERT || "$late" == HALF_TURN_EXPIRES ]]; then
    report 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARM_PASS=true'
  fi
  if [[ "$idle" == YES_DISPOSABLE_QEMU ]]; then
    report 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_IDLE_PASS=true'
  fi
  if [[ "$late" == REPEAT_RESTORE_KEEP ]]; then
    report 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_REPEAT_PASS=true'
  elif [[ "$late" == REPEAT_KEEP_RESTORE ]]; then
    report 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP_FOLLOWUP_PASS=true'
  fi
  report 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_PASS=true'
)

run_native_xdg_multihead_shm_probe() (
  local inventory="${12:-no}"
  if [[ "$inventory" != no && "$inventory" != YES_DISPOSABLE_QEMU ]]; then
    fatal 'invalid_explicit_dual_refresh_inventory_scope'
  fi
  local dir server_pid='' client_pid='' control_pid='' socket='' sequence mixed="${1:-0}" manual="${2:-0}"
  local mode_control=live driver="${3:-ipc}" side="${4:-primary}" late="${5:-no}" idle="${6:-no}" first_candidate=3
  local rotated="${7:-no}" rotation_degrees=0
  local half_settlement=no portrait="${8:-no}" preview_angle=180 restored_viewport=2304x768
  local bound_absolute="${9:-no}" black_boot="${10:-no}" unplug="${11:-no}" survivor=no rotate_removed=no dense_survivor=no
  # Slot 12 is reserved for inventory. Translated preview has its own opt-in.
  local translated="${13:-no}"
  [[ "$#" -le 13 && ( "$#" -ne 13 || "$translated" == YES_DISPOSABLE_QEMU ) ]] ||
    fatal 'unexpected_native_multihead_fixture_arguments'
  [[ "$translated" == no || ( "$translated" == YES_DISPOSABLE_QEMU && "$inventory" == no &&
    "$mixed:$manual:$driver:$side:$late:$idle:$rotated:$portrait:$bound_absolute:$black_boot:$unplug" == 0:1:ipc:primary:no:no:no:no:no:no:no ) ]] ||
    fatal 'translated_preview_requires_exact_no_detach_fixture'
  if [[ "$unplug" == ROTATE_REMOVED_DISPOSABLE_QEMU ]]; then
    [[ "$mixed" == 0 ]] || fatal 'rotated_withdrawal_requires_unscaled_heads'
    rotate_removed=YES_DISPOSABLE_QEMU
    unplug=SURVIVOR_DISPOSABLE_QEMU
  elif [[ "$unplug" == DENSE_SURVIVOR_DISPOSABLE_QEMU ]]; then
    [[ "$mixed" == 1 ]] || fatal 'dense_survivor_requires_mixed_density_fixture'
    dense_survivor=YES_DISPOSABLE_QEMU
    unplug=SURVIVOR_DISPOSABLE_QEMU
  fi
  if [[ "$unplug" == SURVIVOR_DISPOSABLE_QEMU ]]; then
    survivor=YES_DISPOSABLE_QEMU
    unplug=YES_DISPOSABLE_QEMU
  fi
  [[ "$unplug" == no || ( "$unplug" == YES_DISPOSABLE_QEMU &&
    ( "$mixed" == 0 || ( "$mixed" == 1 && "$survivor" == YES_DISPOSABLE_QEMU ) ) &&
    "$manual:$driver:$side:$late:$idle:$rotated:$portrait:$bound_absolute:$black_boot" == 0:ipc:primary:no:no:no:no:no:no ) ]] ||
    fatal 'preview_unplug_requires_isolated_two_output_fixture'
  [[ "$black_boot" == no || ( "$black_boot" == YES_DISPOSABLE_QEMU &&
    "$mixed:$manual:$driver:$side:$late:$idle:$rotated:$portrait:$bound_absolute" == 0:0:ipc:primary:no:no:no:no:no ) ]] ||
    fatal 'dual_black_boot_requires_plain_two_output_fixture'
  case "$portrait:$mixed:$driver:$side:$late:$manual" in
    no:*) ;;
    90:1:gtk:half-turn:HALF_TURN_KEEP:2) preview_angle=90 ;;
    270:1:gtk:half-turn:HALF_TURN_EXPIRES:0) preview_angle=270 ;;
    *) fatal 'invalid_live_portrait_fixture_scope' ;;
  esac
  case "$rotated:$mixed:$manual:$driver:$side:$late:$idle" in
    no:*) ;;
    YES_DISPOSABLE_QEMU:1:0:ipc:primary:no:no) rotation_degrees=180 ;;
    YES_DISPOSABLE_QEMU_90:1:0:ipc:primary:no:no) rotation_degrees=90 ;;
    YES_DISPOSABLE_QEMU_270:1:0:ipc:primary:no:no) rotation_degrees=270 ;;
    *) fatal 'invalid_native_multihead_rotation_fixture' ;;
  esac
  [[ "$bound_absolute" == no || ( "$bound_absolute" == YES_DISPOSABLE_QEMU && "$rotation_degrees" == 270 ) ]] ||
    fatal 'bound_absolute_requires_the_isolated_right_portrait'
  local candidate_size=1024x768 candidate_viewport=2048x768 candidate_seam=1024
  if [[ "$side" == secondary ]]; then
    [[ "$driver" == gtk && "$manual" == 2 && "$mixed" == 0 ]] ||
      fatal 'secondary_display_selection_fixture_scope_conflict'
    candidate_seam=1280
  elif [[ "$side" == half-turn ]]; then
    [[ "$driver" == gtk && ( "$mixed" == 0 ||
        ( "$mixed" == 1 && "$rotated" == no &&
          ( "$late:$manual" == HALF_TURN_KEEP:2 || "$portrait" != no ) ) ) ]] ||
      fatal 'live_half_turn_fixture_scope_conflict'
    case "$late:$manual" in
      REARM_AFTER_REVERT:1) half_settlement=revert ;;
      HALF_TURN_KEEP:2) half_settlement=keep ;;
      HALF_TURN_EXPIRES:0) half_settlement=expire ;;
      *) fatal 'live_half_turn_fixture_scope_conflict' ;;
    esac
    candidate_viewport=2304x768
    if [[ "$mixed" == 1 ]]; then
      restored_viewport=1963x512
      candidate_viewport=1963x512
      if [[ "$portrait" != no ]]; then candidate_viewport=1792x683; fi
    fi
    candidate_seam=1280
  elif [[ "$side" != primary ]]; then
    fatal 'unknown_display_selection_fixture_head'
  fi
  local -a server_environment=() client_environment=()
  local active_selected="${MELANIA_QEMU_DUAL_REFRESH_ACTIVE_SELECTED:-}"
  if [[ -n "$active_selected" ]]; then
    [[ "$active_selected" == YES_DISPOSABLE_QEMU && "$inventory" == YES_DISPOSABLE_QEMU &&
       "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}" == YES_DISPOSABLE_QEMU &&
       "${MELANIA_QEMU_DUAL_REFRESH_R1_READ_ONLY:-}" == YES_DISPOSABLE_QEMU &&
       -z "${MELANIA_QEMU_DUAL_REFRESH_LATE_QUEUE:-}" && -z "${MELANIA_QEMU_DUAL_REFRESH_TAGGED:-}" ]] ||
      fatal 'invalid_explicit_active_selected_scope'
    server_environment+=(MELANIA_NATIVE_QEMU_ACTIVE_RETAINED_RATE=YES_DISPOSABLE_QEMU)
  fi
  local settings_try="${MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY:-}" keep_selected=0
  if [[ -n "$settings_try" ]]; then
    [[ ( "$settings_try" == YES_DISPOSABLE_QEMU || "$settings_try" == YES_DISPOSABLE_QEMU_GTK ||
         "$settings_try" == YES_DISPOSABLE_QEMU_REVERT || "$settings_try" == YES_DISPOSABLE_QEMU_GTK_REVERT ||
         "$settings_try" == YES_DISPOSABLE_QEMU_KEEP || "$settings_try" == YES_DISPOSABLE_QEMU_GTK_KEEP ) &&
       "$active_selected" == YES_DISPOSABLE_QEMU ]] ||
      fatal 'retained_settings_requires_exact_active_selected_scope'
    server_environment+=(MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_TRY=YES_DISPOSABLE_QEMU)
    if [[ "$settings_try" == YES_DISPOSABLE_QEMU_REVERT || "$settings_try" == YES_DISPOSABLE_QEMU_GTK_REVERT ]]; then
      server_environment+=(MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_REVERT=YES_DISPOSABLE_QEMU)
    elif [[ "$settings_try" == YES_DISPOSABLE_QEMU_KEEP || "$settings_try" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
      keep_selected=1
      server_environment+=(MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_KEEP=YES_DISPOSABLE_QEMU)
    fi
  fi

  local fresh_preview_frame="${MELANIA_QEMU_DUAL_REFRESH_FRESH_FRAME:-}" forbidden_frame=4
  if [[ -n "$fresh_preview_frame" ]]; then
    [[ "$fresh_preview_frame" == YES_DISPOSABLE_QEMU && "$settings_try" == YES_DISPOSABLE_QEMU_GTK ]] ||
      fatal 'fresh_selected_frame_requires_isolated_gtk_timeout'
    server_environment+=(MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRAME=YES_DISPOSABLE_QEMU)
    forbidden_frame=5
  fi

  local late_queue="${MELANIA_QEMU_DUAL_REFRESH_LATE_QUEUE:-}"
  if [[ -n "$late_queue" ]]; then
    [[ "$late_queue" == YES_DISPOSABLE_QEMU && "$inventory" == YES_DISPOSABLE_QEMU &&
       "${MELANIA_QEMU_DUAL_REFRESH_R1_READ_ONLY:-}" == YES_DISPOSABLE_QEMU &&
       "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}" == YES_DISPOSABLE_QEMU &&
       -z "${MELANIA_QEMU_DUAL_REFRESH_TAGGED:-}" ]] || fatal 'invalid_explicit_late_queue_scope'
    server_environment+=(MELANIA_NATIVE_QEMU_LATE_QUEUE_READ_ONLY=YES_DISPOSABLE_QEMU)
  fi
  if [[ "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}" == YES_DISPOSABLE_QEMU ]]; then
    [[ "$inventory" == YES_DISPOSABLE_QEMU && "${MELANIA_QEMU_DUAL_REFRESH_KERNEL_OFFERS:-}" == YES_DISPOSABLE_QEMU ]] ||
      fatal 'exact_right_startup_requires_kernel_offers_inventory'
    server_environment+=(MELANIA_NATIVE_QEMU_EXACT_RIGHT_DMT_BOOT=YES_DISPOSABLE_QEMU)
    case "${MELANIA_QEMU_DUAL_REFRESH_R0:-}" in
      YES_DISPOSABLE_QEMU)
        server_environment+=(MELANIA_NATIVE_QEMU_RIGHT_RATE_R0=YES_DISPOSABLE_QEMU)
        case "${MELANIA_QEMU_DUAL_REFRESH_R1_READ_ONLY:-}" in
          YES_DISPOSABLE_QEMU)
            server_environment+=(MELANIA_NATIVE_QEMU_RIGHT_RATE_R1_READ_ONLY=YES_DISPOSABLE_QEMU)
            case "${MELANIA_QEMU_DUAL_REFRESH_TAGGED:-}" in
              YES_DISPOSABLE_QEMU) server_environment+=(MELANIA_NATIVE_QEMU_RIGHT_RATE_TAGGED=YES_DISPOSABLE_QEMU) ;;
              '') ;;
              *) fatal 'invalid_explicit_tagged_rate_scope' ;;
            esac ;;
          '') ;;
          *) fatal 'invalid_explicit_R1_read_only_scope' ;;
        esac ;;
      '') ;;
      *) fatal 'invalid_explicit_right_rate_test_only_scope' ;;
    esac
  fi
  if [[ "$unplug" == YES_DISPOSABLE_QEMU ]]; then
    server_environment+=(MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH=YES_DISPOSABLE_QEMU)
    if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
      server_environment+=(MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR=YES_DISPOSABLE_QEMU)
      if [[ "$rotate_removed" == YES_DISPOSABLE_QEMU ]]; then
        server_environment+=(MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED=YES_DISPOSABLE_QEMU
          MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU
          MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN=YES_DISPOSABLE_QEMU)
        client_environment+=(MELANIA_QEMU_PREVIEW_HALF_TURN=YES_DISPOSABLE_QEMU
          MELANIA_QEMU_LATE_PREVIEW=HALF_TURN_WITHDRAWAL)
        first_candidate=5
      elif [[ "$dense_survivor" == YES_DISPOSABLE_QEMU ]]; then
        server_environment+=(MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE=YES_DISPOSABLE_QEMU)
        client_environment+=(MELANIA_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE=YES_DISPOSABLE_QEMU)
      elif [[ "$mixed" == 1 ]]; then
        server_environment+=(MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_MIXED_STARTUP=YES_DISPOSABLE_QEMU)
      fi
    fi
  fi
  if [[ "$black_boot" == YES_DISPOSABLE_QEMU ]]; then
    server_environment+=(MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$half_settlement" != no ]]; then
    first_candidate=5
    server_environment+=(MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_LATE_PREVIEW="$late")
  elif [[ "$late" == YES_DISPOSABLE_QEMU || "$late" == REARM_AFTER_REVERT || ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) ]]; then
    [[ "$driver" == gtk && "$mixed" == 0 &&
       ( ( "$late" == YES_DISPOSABLE_QEMU && "$manual" == 2 ) ||
         ( "$side" == primary && ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) && "$manual" == 2 ) ||
         ( "$side" == primary && "$late" == REARM_AFTER_REVERT && "$manual" == 1 ) ) ]] ||
      fatal 'late_display_selection_fixture_scope_conflict'
    first_candidate=5
    server_environment+=(MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_LATE_PREVIEW="$late")
    if [[ ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) ]]; then
      server_environment+=(MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP=YES_DISPOSABLE_QEMU)
      if [[ "$late" == REPEAT_KEEP_RESTORE ]]; then
        server_environment+=(MELANIA_NATIVE_QEMU_GTK_KEEP_FOLLOWUP_STARTUP=YES_DISPOSABLE_QEMU)
      fi
    fi
  elif [[ "$idle" == YES_DISPOSABLE_QEMU ]]; then
    [[ "$driver" == gtk && "$side" == primary && "$manual" == 0 && "$mixed" == 0 ]] ||
      fatal 'idle_display_catalog_fixture_scope_conflict'
    server_environment+=(MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_IDLE_CATALOG=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$unplug" == YES_DISPOSABLE_QEMU ]]; then
    mode_control=live-unplug
    [[ "$rotate_removed" != YES_DISPOSABLE_QEMU ]] || mode_control=live-rotated-unplug
    if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
      client_environment+=(MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT=YES_DISPOSABLE_QEMU)
    else
      client_environment+=(MELANIA_QEMU_PACED_LIVE_MODE_KEEP=YES_DISPOSABLE_QEMU)
    fi
  fi
  if [[ "$manual" == 1 ]]; then
    [[ "$mixed" == 0 ]] || fatal 'native_xdg_multihead_revert_fixture_scope_conflict'
    mode_control=live-revert
    client_environment+=(MELANIA_QEMU_PACED_LIVE_MODE_REVERT=YES_DISPOSABLE_QEMU)
  elif [[ "$manual" == 2 ]]; then
    [[ "$mixed" == 0 || "$half_settlement" == keep ]] || fatal 'native_xdg_multihead_keep_fixture_scope_conflict'
    mode_control=live-keep
    client_environment+=(MELANIA_QEMU_PACED_LIVE_MODE_KEEP=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$side" == secondary ]]; then
    if [[ "$late" == YES_DISPOSABLE_QEMU ]]; then
      server_environment+=(MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP=YES_DISPOSABLE_QEMU)
    fi
    client_environment+=(MELANIA_QEMU_PREVIEW_SECONDARY=YES_DISPOSABLE_QEMU)
  elif [[ "$side" == half-turn ]]; then
    if [[ "$portrait" == no ]]; then
      server_environment+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN=YES_DISPOSABLE_QEMU)
    else
      server_environment+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN=YES_DISPOSABLE_QEMU_PORTRAIT)
      client_environment+=(MELANIA_QEMU_LIVE_PORTRAIT_DEGREES="$portrait")
      if [[ "$portrait" == 90 && "$half_settlement" == keep ]]; then
        server_environment+=(MELANIA_NATIVE_XDG_SHM_PAINT_FAILURE_PROOF=YES_DISPOSABLE_QEMU)
        server_environment+=(MELANIA_NATIVE_XDG_SHM_EGL_RETRY_PROOF=YES_DISPOSABLE_QEMU)
      fi
    fi
    client_environment+=(MELANIA_QEMU_PREVIEW_HALF_TURN=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$mixed" == 1 ]]; then
    server_environment+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_MIXED_SCALE=YES_DISPOSABLE_QEMU)
    if ((rotation_degrees!=0)); then
      server_environment+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT="$rotated")
      client_environment+=(MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_ROTATED_RIGHT="$rotated")
    elif [[ "$half_settlement" == no && "$survivor" == no ]]; then
      client_environment+=(MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_POINTER=YES_DISPOSABLE_QEMU)
    fi
  fi
  if [[ "$bound_absolute" == YES_DISPOSABLE_QEMU ]]; then
    server_environment+=(MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_EXPECT_BOUND_ABSOLUTE=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$inventory" == no && ( "$mixed" == 0 || "$half_settlement" != no || "$survivor" == YES_DISPOSABLE_QEMU ) ]]; then
    server_environment+=(MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP=YES_DISPOSABLE_QEMU)
    if [[ "$idle" != YES_DISPOSABLE_QEMU ]]; then
      client_environment+=(MELANIA_QEMU_PACED_LIVE_MODE_PREVIEW=YES_DISPOSABLE_QEMU)
    fi
  fi
  # Only this exact unscaled GTK half-turn revert/rearm startup gets the
  # existing longer QEMU mailbox bucket, not Keep, portrait, or detach.
  if [[ "$driver:$side:$late:$manual:$mixed:$portrait:$rotated:$unplug:$survivor:$bound_absolute:$black_boot:$idle:$translated" == gtk:half-turn:REARM_AFTER_REVERT:1:0:no:no:no:no:no:no:no:no ]]; then
    server_environment+=(MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC=gtk-half-turn-revert
      MELANIA_NATIVE_QEMU_GTK_HALF_TURN_REVERT_STARTUP=YES_DISPOSABLE_QEMU)
  fi
  if [[ "$translated" == YES_DISPOSABLE_QEMU ]]; then
    server_environment+=(MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC=translated-preview-revert
      MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN=YES_DISPOSABLE_QEMU)
    client_environment+=(MELANIA_QEMU_PREVIEW_HALF_TURN=YES_DISPOSABLE_QEMU
      MELANIA_QEMU_LATE_PREVIEW=HALF_TURN_TRANSLATED_REVERT)
    mode_control=live-translated-revert
    first_candidate=5
    candidate_viewport=2368x768
    restored_viewport=2368x768
    candidate_seam=1344
  fi
  local server=/mnt/melania-native/melania-native
  local client=/mnt/melania-native/melania-two-continuous-client
  [[ -x "$server" && -x "$client" ]] || fatal 'native_xdg_multihead_binaries_missing'
  dir="$(mktemp -d -t melania-xdg-multihead-XXXXXX)"
  local secondary_choice="$dir/secondary-choice"
  if [[ "$side" == secondary || "$late" == REPEAT_KEEP_RESTORE ]]; then
    client_environment+=(MELANIA_QEMU_SECONDARY_CHOICE_FILE="$secondary_choice")
  fi
  trap 'if [[ -n "$control_pid" ]]; then kill -TERM "$control_pid" 2>/dev/null || true; fi; if [[ -n "$client_pid" ]]; then kill -TERM "$client_pid" 2>/dev/null || true; fi; if [[ -n "$server_pid" ]]; then kill -TERM "$server_pid" 2>/dev/null || true; fi; cat "$dir/server.log" "$dir/client.log" 2>/dev/null || true; rm -rf "$dir"' EXIT
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
  MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
    env "${server_environment[@]}" "$server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  for _ in $(seq 1 400); do
    socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log" | head -n 1)"
    [[ -n "$socket" ]] && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .05
  done
  [[ -n "$socket" ]] || fatal 'native_xdg_multihead_wayland_socket_missing'
  if [[ "$inventory" == YES_DISPOSABLE_QEMU ]]; then
    [[ "$#" == 12 && "$mixed" == 0 && "$manual" == 0 && "$driver" == ipc &&
       "$idle" == no && "$black_boot" == no && "$bound_absolute" == no && "$unplug" == no &&
       "$rotated" == no && "$portrait" == no && "$late" == no && "$side" == primary ]] ||
      fatal 'dual_refresh_inventory_disallows_other_scenarios'
    [[ "$(grep -Fxc 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2' "$dir/server.log")" == 1 ]] ||
      fatal 'dual_refresh_inventory_missing_two_kernel_fronts'
    if [[ "${MELANIA_QEMU_DUAL_REFRESH_R0:-}" == YES_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -c '^MELANIA_NATIVE_QEMU_RIGHT_RATE_R0=' "$dir/server.log")" == 1 ]] ||
        fatal 'dual_refresh_R0_required_before_ready'
      if [[ "${MELANIA_QEMU_DUAL_REFRESH_R1_READ_ONLY:-}" == YES_DISPOSABLE_QEMU ]]; then
        [[ "$(grep -c '^MELANIA_NATIVE_QEMU_RIGHT_RATE_R1_READ_ONLY=' "$dir/server.log")" == 1 ]] ||
          fatal 'dual_refresh_R1_required_before_ready'
        if [[ "${MELANIA_QEMU_DUAL_REFRESH_TAGGED:-}" == YES_DISPOSABLE_QEMU ]]; then
          [[ "$(grep -c '^MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=' "$dir/server.log")" == 2 ]] ||
            fatal 'tagged_rate_candidate_and_restore_missing_before_ready'
        fi
      fi
    fi
    report 'MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true'
    local inspect_mode=--dual-secondary-capability
    if [[ "${MELANIA_QEMU_DUAL_REFRESH_EDID:-}" == YES_DISPOSABLE_QEMU ]]; then
      inspect_mode=--dual-secondary-edid-capability
    elif [[ "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}" == YES_DISPOSABLE_QEMU ]]; then
      inspect_mode=--dual-secondary-exact-active
    fi
    MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
      MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU timeout 5s \
      python3 /mnt/melania-native/qemu-native-refresh-probe.py "$inspect_mode" ||
        fatal 'dual_refresh_inventory_observer_failed'
    if [[ "$active_selected" == YES_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_NATIVE_QEMU_ROTATION_SPARE=Normal scale120=180 samples=4' "$dir/server.log")" == 1 ]] &&
        [[ "$(grep -c '^MELANIA_NATIVE_QEMU_ROTATION_SPARE=' "$dir/server.log")" == 1 ]] ||
        fatal 'active_selected_normal_spare_scope_missing'
      local capture_gate="$dir/active-selected-captured"
      local -a keep_client=()
      if [[ "$keep_selected" == 1 ]]; then
        keep_client+=(MELANIA_QEMU_ACTIVE_SELECTED_RATE_KEEP=YES_DISPOSABLE_QEMU)
      fi
      if [[ -n "$fresh_preview_frame" ]]; then
        keep_client+=(MELANIA_QEMU_ACTIVE_SELECTED_RATE_FRESH_FRAME=YES_DISPOSABLE_QEMU)
      fi
      local gtk_decision_gate='' gtk_decision_tag=''
      if [[ "$settings_try" == YES_DISPOSABLE_QEMU_GTK || "$settings_try" == YES_DISPOSABLE_QEMU_GTK_REVERT ||
            "$settings_try" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
        local -a decision_gui_env=()
        if [[ "$settings_try" == YES_DISPOSABLE_QEMU_GTK_REVERT ]]; then
          gtk_decision_tag=REVERT
        elif [[ "$settings_try" == YES_DISPOSABLE_QEMU_GTK_KEEP ]]; then
          gtk_decision_tag=KEEP
        fi
        if [[ -n "$gtk_decision_tag" ]]; then
          gtk_decision_gate="$dir/gtk-${gtk_decision_tag,,}-candidate"
          decision_gui_env+=("MELANIA_QEMU_GTK_RETAINED_REFRESH_${gtk_decision_tag}_GATE=$gtk_decision_gate")
        fi
        local gtk_binary=/mnt/melania-native/melania-gtk-display-fixture
        local endpoint="$XDG_RUNTIME_DIR/melania-$server_pid-display-preview.sock"
        [[ -x "$gtk_binary" && ! -e "$endpoint" ]] || fatal 'retained_settings_gtk_startup_scope_invalid'
        MELANIA_DISPLAY_PREVIEW_SOCKET="$endpoint" MELANIA_QEMU_GTK_RETAINED_REFRESH=YES_DISPOSABLE_QEMU \
          GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo \
          env "${decision_gui_env[@]}" timeout --signal=TERM --kill-after=3s 30s xvfb-run -a "$gtk_binary" \
          --ignored --exact qemu_display_fixture::gtk_settings_requests_exact_same_size_refresh --nocapture \
          > "$dir/retained-settings-gtk.log" 2>&1 &
        control_pid=$!
        for _ in $(seq 1 200); do
          grep -Fxq 'MELANIA_QEMU_GTK_RETAINED_REFRESH_READY=true' "$dir/retained-settings-gtk.log" && break
          kill -0 "$control_pid" && kill -0 "$server_pid" || break
          sleep .05
        done
        grep -Fxq 'MELANIA_QEMU_GTK_RETAINED_REFRESH_READY=true' "$dir/retained-settings-gtk.log" ||
          { cat "$dir/retained-settings-gtk.log"; fatal 'retained_settings_gtk_not_ready'; }
      fi
      MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM \
      MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU WAYLAND_DISPLAY="$socket" \
      MELANIA_QEMU_ACTIVE_SELECTED_RATE_WIRE=YES_DISPOSABLE_QEMU \
      MELANIA_QEMU_ACTIVE_SELECTED_RATE_CAPTURE_GATE="$capture_gate" \
        env "${keep_client[@]}" timeout --signal=TERM --kill-after=2s 82s "$client" > "$dir/client.log" 2>&1 &
      client_pid=$!
      wait_active_selected() {
        local file="$1" marker="$2" seconds="$3"
        local until=$((SECONDS + seconds)) status
        while ((SECONDS < until)); do
          if grep -Eq "$marker" "$file"; then return 0; fi
          if ! kill -0 "$server_pid" 2>/dev/null; then
            status=0
            wait "$server_pid" || status=$?
            server_pid=''
            if [[ "$status" == 74 ]]; then
              report 'MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=true'
              exit 74
            fi
            fatal "active_selected_server_exited_before_required_marker_status_$status"
          fi
          kill -0 "$client_pid" 2>/dev/null || fatal 'active_selected_original_client_exited'
          sleep .05
        done
        fatal "active_selected_missing_$file marker=$marker"
      }
      capture_active_selected() {
        local rate="$1" label="$2" raw
        raw="$(MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
          MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU \
          MELANIA_QEMU_ACTIVE_SELECTED_RATE_CAPTURE=YES_DISPOSABLE_QEMU timeout 5s \
          python3 /mnt/melania-native/qemu-native-refresh-probe.py --dual-secondary-active-rate "$rate")" ||
          fatal "active_selected_independent_readback_missing_$rate"
        report "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_$label=$raw"
      }
      local settings_socket='' settings_receipt
      if [[ "$settings_try" == YES_DISPOSABLE_QEMU || "$settings_try" == YES_DISPOSABLE_QEMU_REVERT ||
            "$settings_try" == YES_DISPOSABLE_QEMU_KEEP ]]; then
        wait_active_selected "$dir/server.log" '^MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_SOCKET=' 12
        settings_socket="$(sed -n 's/^MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_SOCKET=//p' "$dir/server.log")"
        [[ -S "$settings_socket" ]] || fatal 'retained_settings_catalog_socket_missing'
        settings_receipt="$(MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST=YES_DISPOSABLE_QEMU timeout 7s \
          python3 /mnt/melania-native/qemu-native-refresh-probe.py --retained-settings-refresh-try "$settings_socket")" ||
          fatal 'retained_settings_catalog_request_failed'
        report "$settings_receipt"
      elif [[ "$settings_try" == YES_DISPOSABLE_QEMU_GTK ]]; then
        local gtk_rc=0
        wait "$control_pid" || gtk_rc=$?
        control_pid=''
        cat "$dir/retained-settings-gtk.log"
        [[ "$gtk_rc" == 0 ]] &&
          [[ "$(grep -Fxc 'MELANIA_QEMU_GTK_RETAINED_REFRESH_QUEUED=true' "$dir/retained-settings-gtk.log")" == 1 ]] ||
          fatal 'retained_settings_gtk_apply_failed'
      elif [[ -n "$gtk_decision_tag" ]]; then
        wait_active_selected "$dir/retained-settings-gtk.log" '^MELANIA_QEMU_GTK_RETAINED_REFRESH_QUEUED=true$' 12
      fi
      wait_active_selected "$dir/client.log" '^MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE .* refresh_millihz=74993 ' 18
      capture_active_selected 74993 74993
      if [[ -n "$fresh_preview_frame" ]]; then
        wait_active_selected "$dir/server.log" '^MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRONT_VERIFIED=generation=3 ' 22
        wait_active_selected "$dir/client.log" '^MELANIA_QEMU_ACTIVE_SELECTED_PREVIEW_FRAME_CALLBACK=.+sequence:3$' 5
        capture_active_selected 74993 AFTER_CLIENT
      fi
      if [[ "$settings_try" == YES_DISPOSABLE_QEMU_REVERT ]]; then
        local revert_receipt
        revert_receipt="$(MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST=YES_DISPOSABLE_QEMU timeout 7s \
          python3 /mnt/melania-native/qemu-native-refresh-probe.py --retained-settings-refresh-revert "$settings_socket")" ||
          fatal 'retained_settings_manual_revert_failed'
        report "$revert_receipt"
      elif [[ "$settings_try" == YES_DISPOSABLE_QEMU_KEEP ]]; then
        local keep_receipt
        keep_receipt="$(MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST=YES_DISPOSABLE_QEMU timeout 7s \
          python3 /mnt/melania-native/qemu-native-refresh-probe.py --retained-settings-refresh-keep "$settings_socket")" ||
          fatal 'retained_settings_keep_request_failed'
        report "$keep_receipt"
      elif [[ -n "$gtk_decision_tag" ]]; then
        local gtk_stage gtk_rc=0
        gtk_stage="$(mktemp "$dir/.gtk-decision-candidate.XXXXXX")" || fatal 'gtk_decision_capture_stage_failed'
        printf 'candidate-observed\n' >"$gtk_stage" &&
          mv -T -- "$gtk_stage" "$gtk_decision_gate" || fatal 'gtk_decision_capture_receipt_failed'
        wait "$control_pid" || gtk_rc=$?
        control_pid=''
        cat "$dir/retained-settings-gtk.log"
        [[ "$gtk_rc" == 0 ]] &&
          [[ "$(grep -Fxc "MELANIA_QEMU_GTK_RETAINED_${gtk_decision_tag}_ACK=true" "$dir/retained-settings-gtk.log")" == 1 ]] ||
          fatal "retained_settings_gtk_${gtk_decision_tag,,}_failed"
      fi
      local held_proof='restored-observed'
      if [[ "$keep_selected" == 1 ]]; then
        wait_active_selected "$dir/server.log" '^MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_ADOPTED=true$' 12
        capture_active_selected 74993 KEPT_HELD
        held_proof='kept-observed'
      else
        wait_active_selected "$dir/server.log" '^MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_RETURNED_ORIGINALS=true$' 61
        wait_active_selected "$dir/client.log" '^MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE .* refresh_millihz=60004 ' 3
        capture_active_selected 60004 60004
      fi
      # Publish the receipt as one directory entry, after its complete bytes
      # are visible. The client must never observe the file mid-write.
      local capture_stage
      capture_stage="$(mktemp "$dir/.active-selected-captured.XXXXXX")" ||
        fatal 'active_selected_capture_receipt_stage_failed'
      printf '%s\n' "$held_proof" >"$capture_stage" &&
        mv -T -- "$capture_stage" "$capture_gate" ||
        fatal 'active_selected_capture_receipt_publish_failed'
      wait_active_selected "$dir/client.log" '^MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT=' 8
      if [[ "$keep_selected" == 1 ]]; then
        # The guest reader waits independently, after the candidate was
        # announced and accepted. It does not own the policy deadline.
        local held_ms
        held_ms="$(python3 -c 'import time; t=time.monotonic_ns(); time.sleep(50); print((time.monotonic_ns()-t)//1000000)')"
        report "MELANIA_QEMU_ACTIVE_SELECTED_KEEP_HELD_MS=$held_ms"
        capture_active_selected 74993 KEPT_AFTER_DEADLINE
      fi
      kill -0 "$client_pid" || fatal 'active_selected_client_not_alive_at_close'
      kill -TERM "$server_pid" || fatal 'active_selected_failed_to_request_console_close'
      local status=0
      wait "$server_pid" || status=$?
      server_pid=''
      if [[ "$status" == 74 ]]; then
        report 'MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=true'
        exit 74
      fi
      [[ "$status" == 0 ]] &&
        grep -Fqx 'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' "$dir/server.log" &&
        grep -Fqx 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true' "$dir/server.log" &&
        ! grep -Eq "^MELANIA_NATIVE_(CONTINUOUS_FRAME_SUBMITTED=${forbidden_frame}|WINDOW_REMOVED=|PERSISTENT_KMS_DRAIN_PENDING=)" "$dir/server.log" ||
        fatal 'active_selected_console_shutdown_did_not_preserve_both_original_roles'
      capture_stage="$(mktemp "$dir/.active-selected-console.XXXXXX")" ||
        fatal 'active_selected_console_receipt_stage_failed'
      printf 'console-restored\n' >"$capture_stage" &&
        mv -T -- "$capture_stage" "$capture_gate.shutdown-ok" ||
        fatal 'active_selected_console_receipt_publish_failed'
      wait "$client_pid" || fatal 'active_selected_original_client_close_failed'
      client_pid=''
      grep -Fqx 'MELANIA_QEMU_ACTIVE_SELECTED_CLIENT_EXIT_AFTER_CONSOLE=true' "$dir/client.log" ||
        fatal 'active_selected_actual_client_exit_order_missing'
    elif [[ "$late_queue" == YES_DISPOSABLE_QEMU ]]; then
      local late_gate="$dir/late-queue-sampled"
      MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM \
      MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU WAYLAND_DISPLAY="$socket" \
      MELANIA_QEMU_LATE_QUEUE_CLIENT_GATE="$late_gate" \
        timeout --signal=TERM --kill-after=2s 16s "$client" > "$dir/client.log" 2>&1 &
      client_pid=$!
      for _ in $(seq 1 200); do
        if grep -Fqx 'MELANIA_NATIVE_QEMU_LATE_QUEUE_BRIDGE_READ_ONLY_RETURNED=true' "$dir/server.log" &&
           grep -q '^MELANIA_QEMU_LATE_QUEUE_CLIENT_HELD=' "$dir/client.log"; then break; fi
        kill -0 "$client_pid" && kill -0 "$server_pid" || fatal 'late_queue_original_client_or_bridge_died'
        sleep .03
      done
      grep -Fqx 'MELANIA_NATIVE_QEMU_LATE_QUEUE_BRIDGE_READ_ONLY_RETURNED=true' "$dir/server.log" ||
        fatal 'late_queue_worker_return_missing'
      grep -q '^MELANIA_QEMU_LATE_QUEUE_CLIENT_HELD=' "$dir/client.log" ||
        fatal 'late_queue_client_hold_missing'
      local late_sample
      late_sample="$(MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
        MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU timeout 5s \
        python3 /mnt/melania-native/qemu-native-refresh-probe.py --dual-secondary-exact-active)" ||
        fatal 'late_queue_independent_retained_fronts_missing'
      report "MELANIA_QEMU_LATE_QUEUE_ACTIVE=${late_sample#*=}"
      printf 'verified\n' >"$late_gate"
      wait "$client_pid" || fatal 'late_queue_original_client_return_failed'
      client_pid=''
      grep -q '^MELANIA_QEMU_LATE_QUEUE_CLIENT_RETURNED=' "$dir/client.log" ||
        fatal 'late_queue_original_client_return_missing'
    fi
    if [[ "$active_selected" == YES_DISPOSABLE_QEMU ]]; then
      # The active branch above already consumed the real successful
      # server wait, verified KMS restoration and then closed the client.
      [[ -z "$server_pid" ]] || fatal 'active_selected_server_not_retired_once'
    else
      kill -TERM "$server_pid" && wait "$server_pid" || fatal 'dual_refresh_inventory_worker_restore_failed'
      server_pid=''
    fi
    if grep -Eq '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_(MODE_SELECTION|LIVE_MODE_REQUEST_ACCEPTED|LIVE_MODE_CANDIDATE_CRTCS)' "$dir/server.log"; then
      fatal 'dual_refresh_inventory_must_not_submit_a_display_choice'
    fi
    return 0
  fi
  if [[ "$black_boot" == YES_DISPOSABLE_QEMU ]]; then
    awk '
      /^MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_ACK connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+ generation=1$/ {
        if (done || seen[$2]++ || crtcs[$3]++ || fronts[$4]++) exit 1
        count++
      }
      /^MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_PASS=true$/ { if (count != 2 || done++) exit 1 }
      /^MELANIA_NATIVE_WAYLAND_SOCKET_READY=/ { if (done != 1 || ++sockets != 1) exit 1 }
      END { if (count != 2 || done != 1 || sockets != 1) exit 1 }
    ' "$dir/server.log" || fatal 'dual_black_boot_did_not_cover_distinct_live_fronts_before_wayland'
  fi
  run_native_xdg_multihead_client() {
    MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
    MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM \
    MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU WAYLAND_DISPLAY="$socket" \
      env "${client_environment[@]}" timeout --signal=TERM --kill-after=3s 100s "$client" > "$dir/client.log" 2>&1
  }
  if ((rotation_degrees!=0)) && [[ "$bound_absolute" == no ]]; then
    run_native_xdg_multihead_client || fatal 'native_xdg_rotated_right_client_failed'
  elif [[ "$mixed" == 1 && "$half_settlement" == no && "$survivor" == no ]]; then
    local ready=0 last=0 done=0 steps=6 prefix=MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_
    if [[ "$bound_absolute" == YES_DISPOSABLE_QEMU ]]; then
      steps=5
      prefix=MELANIA_QEMU_BOUND_ABSOLUTE_
    fi
    run_native_xdg_multihead_client &
    client_pid=$!
    for _ in $(seq 1 1250); do
      if ((ready==0)) && grep -Fqx "${prefix}READY=true" "$dir/client.log"; then
        ready=1
        report "${prefix}READY=true"
      fi
      while ((last<steps)) && grep -Fqx "${prefix}STEP=$((last+1))" "$dir/client.log"; do
        last=$((last+1))
        report "${prefix}STEP=$last"
      done
      if ((done==0)) && grep -Fqx "${prefix}LOGICAL_COORDS=true" "$dir/client.log"; then
        done=1
        report "${prefix}LOGICAL_COORDS=true"
      fi
      kill -0 "$client_pid" 2>/dev/null || break
      sleep .08
    done
    wait "$client_pid" || fatal 'native_xdg_multihead_pointer_client_failed'
    client_pid=''
    # Check the consumed client receipts directly; the host must also verify
    # its actual physical movement and never substitute a guest clock.
    grep -Fqx "${prefix}LOGICAL_COORDS=true" "$dir/client.log" ||
      fatal 'native_xdg_multihead_logical_pointer_missing'
    ((done==1)) || report "${prefix}LOGICAL_COORDS=true"
  else
    if [[ "$driver" == gtk ]]; then
      [[ "$mode_control" == live-keep || "$idle" == YES_DISPOSABLE_QEMU || "$late" == REARM_AFTER_REVERT || "$half_settlement" == expire ]] ||
        fatal 'gtk_display_invalid_fixture_scope'
      probe_two_head_gtk_mode "$dir/server.log" "$side" "$secondary_choice" "$late" "$idle" "$portrait" >"$dir/mode-control.log" 2>&1 &
    else
      [[ "$driver" == ipc ]] || fatal 'native_xdg_multihead_invalid_fixture_driver'
      probe_two_head_private_mode "$dir/server.log" "$mode_control" "$dir/client.log" >"$dir/mode-control.log" 2>&1 &
    fi
    control_pid=$!
    local live_code=0 control_code=0
    if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
      run_native_xdg_multihead_client &
      client_pid=$!
      for _ in $(seq 1 420); do
        grep -Fxq 'MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT_HELD=true' "$dir/client.log" 2>/dev/null && break
        kill -0 "$client_pid" 2>/dev/null && kill -0 "$server_pid" 2>/dev/null || break
        sleep .1
      done
      grep -Fxq 'MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT_HELD=true' "$dir/client.log" ||
        fatal 'preview_survivor_original_client_did_not_complete_frames'
      kill -TERM "$server_pid"
      wait "$client_pid" || live_code=$?
      client_pid=''
    else
      run_native_xdg_multihead_client || live_code=$?
    fi
    wait "$control_pid" || control_code=$?
    control_pid=''
    cat "$dir/mode-control.log"
    if [[ "$unplug" == YES_DISPOSABLE_QEMU ]]; then
      local server_code=0
      if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
        ((live_code==0 && control_code==0)) || fatal "preview_survivor_unexpected_client_or_controller_${live_code}_${control_code}"
      else
        ((live_code==1 && control_code==0)) || fatal "preview_unplug_unexpected_client_or_controller_${live_code}_${control_code}"
      fi
      for _ in $(seq 1 80); do kill -0 "$server_pid" 2>/dev/null || break; sleep .1; done
      if kill -0 "$server_pid" 2>/dev/null; then fatal 'preview_unplug_server_did_not_end'; fi
      wait "$server_pid" || server_code=$?
      server_pid=''
      [[ "$(cat /sys/class/drm/card0-Virtual-2/status)" == disconnected ]] ||
        fatal 'preview_unplug_secondary_no_longer_disconnected'
      grep -Eq '^MELANIA_QEMU_PREVIEW_UNPLUG_DECISION=(rejected|endpoint-closed)$' "$dir/mode-control.log" ||
        fatal 'preview_unplug_old_keep_not_rejected'
      if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
        ((server_code==0)) || fatal 'preview_survivor_compositor_did_not_exit_cleanly'
        grep -Fqx 'MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT_SERVER_CLOSED=true' "$dir/client.log" &&
          grep -Fqx 'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' "$dir/server.log" ||
          fatal 'preview_survivor_did_not_cleanly_release_lease_and_client'
        ! grep -Fxq 'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true' "$dir/server.log" ||
          fatal 'preview_survivor_took_the_error_cleanup_path'
        awk '
          /^MELANIA_QEMU_PREVIEW_SURVIVOR_SAME_ROLES / {
            if (++roles!=1 || NF!=4 || $2!~/^role_a=[1-9][0-9]*$/ || $3!~/^role_b=[1-9][0-9]*$/ ||
                $4!~/^removed_global=[1-9][0-9]*$/) exit 1
            a=substr($2,8); b=substr($3,8); if (a==b) exit 1
          }
          /^MELANIA_QEMU_PREVIEW_SURVIVOR_FRESH_ORIGINAL_CALLBACK=11 / {
            if (roles!=1 || ++eleven!=1 || $2!="role=" a) exit 1
          }
          /^MELANIA_QEMU_PREVIEW_SURVIVOR_FRESH_ORIGINAL_CALLBACK=12 / {
            if (eleven!=1 || ++twelve!=1 || $2!="role=" b) exit 1
          }
          END {if (roles!=1 || eleven!=1 || twelve!=1) exit 1}
        ' "$dir/client.log" || fatal 'preview_survivor_client_replaced_roles_or_lost_frame'
        awk '
          /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_CANDIDATES_RELEASED=4$/ {if (++released!=1) exit 1}
          /^MELANIA_NATIVE_XDG_SHM_PREVIEW_SURVIVOR_WAYLAND / {
            if (released!=1 || ++published!=1 || NF!=4 || $2=="" || $3=="" || $4!="original_roles=2") exit 1
            id=substr($2,10)
          }
          /^MELANIA_NATIVE_XDG_SHM_PREVIEW_SURVIVOR_FRESH_FRAME / {
            if (published!=1 || NF!=7 || ++new>2 || $2!="sequence=" (10+new) ||
                $4!="connector=" id || $7!="role=" new || $6!~/^fb=[1-9][0-9]*$/ ||
                (new==2 && $6==fb)) exit 1
            fb=$6
          }
          /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SINGLE_CONSOLE_RESTORED / {if (new!=2 || ++console!=1) exit 1}
          /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {if (console!=1 || ++closed!=1) exit 1}
          END {if (released!=1 || published!=1 || new!=2 || console!=1 || closed!=1) exit 1}
        ' "$dir/server.log" || fatal 'preview_survivor_missing_real_frames_or_ordered_console_restore'
      else
        ((server_code==1)) || fatal 'preview_unplug_expected_compositor_error'
        grep -Eq '(^MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED=Changed$|live roundtrip output inventory changed|^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_TYPED_BOUNDARY )' "$dir/server.log" &&
          grep -Fqx 'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true' "$dir/server.log" ||
          fatal 'preview_unplug_topology_loss_or_lease_release_not_confirmed'
      fi
      if grep -Eq '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_(KEEP_ADOPTED_CRTCS|LIVE_MODE_RESTORED_CRTCS|LIVE_MODE_RESTORE_COHORT|LIVE_MODE_(TIMEOUT|MANUAL_REVERT)_MS|PINNED_CONSOLE_RESTORED)=' "$dir/server.log"; then
        fatal 'preview_unplug_claimed_recovery_or_adoption'
      fi
      awk '
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_READBACK .* route=retained$/ {
          if (++pinned!=1) exit 1; connector=$2; crtc=$3; fb=$4; removed=$5
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_DETACH_TEST_ONLY / {
          if (pinned!=1 || ++tested!=1 || $2!=connector || $3!=fb || $4!=removed) exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_REAL_DETACH / {
          if (tested!=1 || ++done!=1 || $2!=connector || $3!=crtc || $4!=fb || $5!=removed) exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SURVIVOR_RESTORED / {
          if (done!=1 || ++restored!=1 || NF!=8 || $2!=connector || $3!=crtc ||
              $4!~/^fb=[0-9]+$/ || $4==fb || $5!=removed ||
              $6!="size=1280x800" || $7!="refresh_millihz=74994" ||
              $8!~/^vblank=[0-9]+$/) exit 1
          vblank=$8; restored_fb=$4
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_TYPED_BOUNDARY / {
          if (restored!=1 || ++typed!=1 || NF!=4 || $2!=connector ||
              $3!=removed || $4!=vblank) exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SCENE_STAGED / {
          if (typed!=1 || ++staged!=1 || NF!=5 || $2!=connector ||
              $3!="sequence=10" || $4!~/^generation=[1-9][0-9]*$/ || $5!="roles=2") exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_BOTH_SOURCES_SAMPLED / {
          if (staged!=1 || ++sampled!=1 || NF!=3 ||
              substr($2,11)!=substr(connector,10) || $3!~/^fb=[0-9]+$/ || $3==restored_fb) exit 1
          sampled_fb=$3
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SCENE_REPAINTED / {
          if (sampled!=1 || ++repainted!=1 || NF!=8 || $2!=connector || $3!=crtc ||
              $4!="old_" restored_fb || $5!=sampled_fb ||
              $6!="source_sequence=10" || $7!~/^generation=[1-9][0-9]*$/ || $8!="roles=2") exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_CANDIDATES_RELEASED=4$/ {
          if (repainted!=1 || ++released!=1) exit 1
        }
        /^MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SINGLE_CONSOLE_RESTORED / {
          if (released!=1 || ++console!=1 || NF!=5 || $2!=connector || $3!=crtc ||
              $4!~/^fb=[0-9]+$/ || $4==restored_fb || $4==sampled_fb || $5!=removed) exit 1
        }
        END {if (pinned!=1 || tested!=1 || done!=1 || restored!=1 || typed!=1 ||
                 staged!=1 || repainted!=1 || released!=1 || console!=1) exit 1}
      ' "$dir/server.log" || fatal 'preview_unplug_drm_detach_or_survivor_restore_missing'
      if [[ "$survivor" == YES_DISPOSABLE_QEMU ]]; then
        if [[ "$rotate_removed" == YES_DISPOSABLE_QEMU ]]; then
          grep -Fxq 'MELANIA_QEMU_PREVIEW_ROTATED_RIGHT_PRESENT_BEFORE_LOSS=true' "$dir/mode-control.log" &&
            grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=candidate viewport=2304x768' "$dir/server.log" ||
            fatal 'preview_rotated_output_not_proved_before_withdrawal'
          report 'MELANIA_QEMU_PREVIEW_ROTATE_REMOVED_SURVIVOR_PASS=true'
        elif [[ "$dense_survivor" == YES_DISPOSABLE_QEMU ]]; then
          grep -Fqx 'MELANIA_QEMU_PREVIEW_SURVIVOR_SCALE_CHANGED=180,120:180,180 before_frame=11' "$dir/client.log" &&
            grep -Fqx 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=candidate right_x=683 before_frame=3' "$dir/client.log" &&
            grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=candidate viewport=1707x512' "$dir/server.log" &&
            grep -Fqx 'MELANIA_NATIVE_XDG_SHM_PREVIEW_DENSE_SURVIVOR_BUFFER sequence=11 role=1 source=540x336' "$dir/server.log" &&
            grep -Fqx 'MELANIA_NATIVE_XDG_SHM_PREVIEW_DENSE_SURVIVOR_BUFFER sequence=12 role=2 source=540x336' "$dir/server.log" ||
            fatal 'preview_survivor_150_percent_buffers_or_logical_layout_missing'
          report 'MELANIA_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE_PASS=true'
        elif [[ "$mixed" == 1 ]]; then
          grep -Fqx 'MELANIA_QEMU_PREVIEW_SURVIVOR_SCALE_CHANGED=120,180:120,120 before_frame=11' "$dir/client.log" ||
            fatal 'preview_survivor_original_role_did_not_rescale'
          report 'MELANIA_QEMU_PREVIEW_SURVIVOR_MIXED_DPI_PASS=true'
        else
          report 'MELANIA_QEMU_PREVIEW_SURVIVOR_CONTINUED_PASS=true'
        fi
      else
        report 'MELANIA_QEMU_PREVIEW_UNPLUG_FAIL_CLOSED_PASS=true'
      fi
      return 0
    fi
    ((live_code==0 && control_code==0)) || fatal "native_xdg_multihead_live_client_or_control_failed_${live_code}_${control_code}"
    if [[ "$idle" == YES_DISPOSABLE_QEMU ]]; then
      grep -Fq 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_IDLE_OBSERVED=true' "$dir/mode-control.log" &&
        grep -Fqx 'MELANIA_QEMU_NATIVE_DISPLAY_IDLE_UNCHANGED_AFTER_12=true' "$dir/client.log" ||
        fatal 'gtk_display_idle_catalog_or_wayland_proof_missing'
      if grep -Eq '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_(MODE_SELECTION|LIVE_MODE_REQUEST_ACCEPTED|LIVE_MODE_CANDIDATE_CRTCS|WAYLAND_MODE)[= ]' "$dir/server.log"; then
        fatal 'idle_catalog_attempted_a_modeset_without_a_request'
      fi
    elif ! grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_REQUEST_ACCEPTED=true' "$dir/server.log"; then
      fatal 'native_xdg_multihead_live_worker_request_missing'
    fi
    if [[ "$idle" == YES_DISPOSABLE_QEMU ]]; then
      :
    elif [[ "$driver" == gtk ]]; then
      grep -Fq "MELANIA_QEMU_GTK_NATIVE_DISPLAY_SELECTED=$side" "$dir/mode-control.log" &&
        grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_TRY=true' "$dir/mode-control.log" ||
        fatal 'gtk_display_fixture_actions_not_verified'
      if [[ "$late" == REARM_AFTER_REVERT || "$late" == REPEAT_RESTORE_KEEP || "$half_settlement" == expire ]]; then
        grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARMED=true' "$dir/mode-control.log" ||
          fatal 'gtk_display_fixture_did_not_reopen_the_catalog'
      fi
      if [[ "$late" != REARM_AFTER_REVERT && "$half_settlement" != expire ]]; then
        grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP=true' "$dir/mode-control.log" ||
          fatal 'gtk_display_fixture_keep_not_verified'
      fi
      if [[ "$late" == YES_DISPOSABLE_QEMU || "$late" == REARM_AFTER_REVERT || ( "$late" == REPEAT_RESTORE_KEEP || "$late" == REPEAT_KEEP_RESTORE ) || "$half_settlement" != no ]]; then
        grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_REQUEST_AFTER_FOUR_ACKS=true' "$dir/mode-control.log" &&
          grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=4' "$dir/server.log" ||
          fatal 'gtk_display_fixture_did_not_wait_for_four_ordinary_frames'
      fi
    else
      grep -Fqx 'MELANIA_QEMU_XDG_LIVE_MODE_PRIVATE_IPC_PASS=true' "$dir/mode-control.log" ||
        fatal 'native_xdg_multihead_live_private_ipc_missing'
    fi
    if [[ "$manual" == 1 && "$driver" == ipc ]]; then
      grep -Fqx 'MELANIA_QEMU_XDG_LIVE_MODE_MANUAL_REVERT_PASS=true' "$dir/mode-control.log" ||
        fatal 'native_xdg_multihead_no_authenticated_manual_revert'
    elif [[ "$manual" == 2 && "$driver" == ipc ]]; then
      grep -Fqx 'MELANIA_QEMU_XDG_LIVE_MODE_MANUAL_KEEP_PASS=true' "$dir/mode-control.log" &&
        grep -Fqx 'MELANIA_QEMU_XDG_LIVE_MODE_KEEP_IDLE_REPLAY_REJECTED=true' "$dir/mode-control.log" ||
        fatal 'native_xdg_multihead_no_authenticated_manual_keep'
    fi
  fi
  for _ in $(seq 1 300); do
    [[ "$(grep -c '^MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=' "$dir/server.log" || true)" == 2 ]] && break
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .05
  done
  kill -TERM "$server_pid" || fatal 'native_xdg_multihead_worker_died_before_shutdown'
  wait "$server_pid" || fatal 'native_xdg_multihead_worker_rollback_failed'
  server_pid=''
  grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2' "$dir/server.log" &&
    grep -Fqx 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true' "$dir/server.log" &&
    grep -Fqx 'MELANIA_QEMU_DIRECT_SHM_CLIENT_NO_DMABUF=true' "$dir/client.log" &&
    grep -Fqx 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_TWO_XDG_ROLES=true' "$dir/client.log" ||
    fatal 'native_xdg_multihead_missing_independent_output_or_client_receipt'
  local orientation
  for orientation in Normal Degrees90 Degrees180 Degrees270; do
    grep -Fqx "MELANIA_NATIVE_QEMU_ROTATION_SPARE=$orientation scale120=180 samples=4" "$dir/server.log" ||
      fatal "native_xdg_multihead_rotated_renderer_spare_mismatch_${orientation}"
  done
  if [[ "$mixed" == 0 || "$half_settlement" != no ]]; then
    awk '
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ATOMIC_CONSOLE_RESTORE_CRTCS=2$/ {console=NR; restored++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true$/ {pin=NR; pins++}
      /^MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true$/ {release=NR; releases++}
      END {exit !(restored==1 && pins==1 && releases==1 && console<pin && pin<release)}
    ' "$dir/server.log" || fatal 'native_xdg_multihead_pinned_console_restore_missing'
  fi
  if [[ ( "$mixed" == 0 || "$half_settlement" != no ) && "$idle" != YES_DISPOSABLE_QEMU ]]; then
  if [[ "$side" == secondary ]]; then
    local expected_connector width height rate extra secondary_connector
    read -r expected_connector width height rate extra < "$secondary_choice" ||
      fatal 'secondary_settings_choice_receipt_missing'
    [[ -z "$extra" && "$expected_connector" =~ ^[1-9][0-9]*$ &&
       "$width" =~ ^[1-9][0-9]{2,3}$ && "$height" =~ ^[1-9][0-9]{2,3}$ &&
       "$rate" =~ ^[1-9][0-9]*$ ]] || fatal 'secondary_settings_choice_receipt_invalid'
    ((width>=640 && width<=1600 && height>=480 && height<=1200)) ||
      fatal 'secondary_settings_choice_out_of_scope'
    secondary_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([1-9][0-9]*\) size=1024x768 refresh_millihz=60004$/\1/p' "$dir/server.log")"
    [[ "$expected_connector" == "$secondary_connector" ]] &&
      grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_SELECTION connector=$expected_connector size=${width}x${height} refresh_millihz=$rate" "$dir/server.log" ||
      fatal 'secondary_settings_choice_did_not_apply_the_exact_right_head_timing'
    candidate_size="${width}x${height}"
    candidate_viewport="$((1280+width))x$((height<800 ? height : 800))"
  fi
  grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT=$candidate_size outputs=2 test_only=1 fronts_preserved=1" "$dir/server.log" ||
    fatal 'native_xdg_multihead_live_clients_failed_mode_test_only'
  if [[ "$late" == REPEAT_KEEP_RESTORE ]]; then
    local connector width height rate extra
    read -r connector width height rate extra < "$secondary_choice" ||
      fatal 'kept_followup_second_head_choice_missing'
    [[ -z "$extra" && "$connector" =~ ^[1-9][0-9]*$ &&
       "$width" =~ ^[1-9][0-9]+$ && "$height" =~ ^[1-9][0-9]+$ && "$rate" =~ ^[1-9][0-9]*$ ]] ||
      fatal 'kept_followup_second_head_choice_invalid'
    grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_SELECTION connector=$connector size=${width}x${height} refresh_millihz=$rate" "$dir/server.log" &&
      grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_SECOND_HEAD_ROWS_READY=true' "$dir/mode-control.log" &&
      grep -Fqx 'MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEPT_SECOND_REVERT=true' "$dir/mode-control.log" ||
      fatal 'kept_followup_the_exact_second_gtk_choice_was_not_reverted'
    for sequence in 7 8 11; do
      grep -Fqx "MELANIA_QEMU_XDG_KEEP_FOLLOWUP_SAME_PROXIES_BEFORE_FRAME=$sequence" "$dir/client.log" ||
        fatal "kept_followup_lost_the_original_output_proxies_${sequence}"
    done
    awk '
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=4$/ {first=NR; firsts++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true$/ {handoff=NR; handoffs++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_PREVIEW_AFTER=7$/ {second=NR; seconds++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=/ {
        split($1,k,"="); if (fresh[k[2]] || $2!="crtcs=2") bad=1
        fresh[k[2]]=NR; n++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=/ {
        split($1,k,"="); acks[k[2]]++; ack[k[2]]=NR
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_BASELINE_REPAINTED_CRTCS=2$/ {repaint=NR; repaints++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=11$/ {post11=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=12$/ {post12=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ATOMIC_CONSOLE_RESTORE_CRTCS=2$/ {console=NR}
      END {
        for (i=1;i<=12;i++) if (acks[i]!=1 || (i>1 && ack[i-1]>=ack[i])) bad=1
        exit !(firsts==1 && seconds==1 && handoffs==1 && repaints==1 && n==5 && !bad &&
          ack[4]<first && first<fresh[5] && fresh[5]<fresh[6] && fresh[6]<handoff &&
          handoff<ack[7] && ack[7]<second && second<fresh[8] && fresh[8]<fresh[9] &&
          fresh[9]<fresh[10] && fresh[10]<repaint && repaint<post11 && post11<post12 &&
          post12<console)
      }
    ' "$dir/server.log" || fatal 'kept_followup_frames_or_paired_rollback_out_of_order'
    report 'MELANIA_QEMU_GTK_NATIVE_KEEP_FOLLOWUP_SEQUENCE_PASS=true'
  elif [[ "$late" == REPEAT_RESTORE_KEEP ]]; then
    awk '
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=4$/ {a=NR; first++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER=7$/ {b=NR; second++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_COHORT=true$/ {trial[++trials]=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=/ {
        split($1,key,"="); if (fresh[key[2]] || $2!="crtcs=2") bad=1
        fresh[key[2]]=NR; n++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORED_CRTCS=2$/ {restore=NR; restores++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SCENE_REPAINTED_CRTCS=2$/ {repaint=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_CATALOG_REARMED / {
        split($2,old,"="); split($3,new,"=")
        if (new[2]+0<=old[2]+0) bad=1
        rearm=NR; rearms++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=/ {
        split($1,k,"="); ack[k[2]]=NR; acks[k[2]]++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2$/ {keep=NR; keeps++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true$/ {handoff=NR; handoffs++}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_CATALOG_REARMED / {
        split($2,old,"="); split($3,new,"=")
        if (new[2]+0<=old[2]+0) bad=1
        kept_rearm=NR; kept_rearms++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=11$/ {post11=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=12$/ {post12=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEARDOWN_CRTCS=2$/ {teardown=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ATOMIC_CONSOLE_RESTORE_CRTCS=2$/ {console=NR}
      END {
        for (i=1;i<=12;i++) if (acks[i]!=1 || (i>1 && ack[i-1]>=ack[i])) bad=1
        exit !(first==1 && second==1 && trials==2 && n==5 && restores==1 &&
          rearms==1 && keeps==1 && !bad &&
          ack[4]<a && a<trial[1] && trial[1]<fresh[5] && fresh[5]<fresh[6] &&
          fresh[6]<restore && restore<repaint && repaint<rearm && rearm<ack[7] &&
          ack[7]<b && b<trial[2] && trial[2]<fresh[8] && fresh[8]<fresh[9] &&
          fresh[9]<fresh[10] && fresh[10]<keep && handoffs==1 && keep<handoff && kept_rearms==1 && handoff<kept_rearm && kept_rearm<post11 && post11<post12 &&
          post12<teardown && teardown<console)
      }
    ' "$dir/server.log" || fatal 'two_display_previews_lost_order_or_repeated_a_frame'
    grep -Eq '^MELANIA_QEMU_GTK_NATIVE_DISPLAY_SECOND_TRY_REVISION=[1-9][0-9]*$' "$dir/mode-control.log" &&
      grep -Eq '^MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEPT_CATALOG_REVISION=[1-9][0-9]*$' "$dir/mode-control.log" &&
      grep -Fqx 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=restored right_x=1280 before_frame=7' "$dir/client.log" &&
      grep -Fqx 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=candidate right_x=1024 before_frame=8' "$dir/client.log" &&
      grep -Fqx 'MELANIA_QEMU_XDG_REPEATED_PREVIEW_SAME_PROXIES=true' "$dir/client.log" ||
      fatal 'repeated_display_previews_not_seen_on_same_wayland_globals'
    report 'MELANIA_QEMU_GTK_NATIVE_REPEAT_SEQUENCE_PASS=true'
  else
  awk -v manual="$manual" -v first="$first_candidate" '
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_CRTCS=2$/ {candidate=NR; applies++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORED_CRTCS=2$/ {restored=NR; restores++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_COHORT=true$/ {candidate_cohort=NR; candidate_cohorts++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORE_COHORT=true$/ {restore_cohort=NR; restore_cohorts++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_SWAPCHAIN_SLOTS=2$/ {owned_pairs++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_FRAME_FLIP / {
      split($2,id,"="); split($3,crtc,"="); split($4,fb,"=")
      head=id[2]; front=fb[2]+0
      if (head+0==0 || crtc[2]+0==0 || front==0 || (head in last_front && last_front[head]==front) ||
          (front in owner && owner[front]!=head)) bad=1
      if (!(front in owner)) {owner[front]=head; distinct[head]++}
      last_front[head]=front; flips[head]++
    }
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=/ {
      split($1,key,"="); if (key[2]<first || key[2]>10 || fresh[key[2]] || $2!="crtcs=2") bad=1
      fresh[key[2]]=NR; latest=NR; live_frames++
    }
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_TIMEOUT_MS=/ {split($1,key,"="); elapsed=key[2]+0; timeouts++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_MANUAL_REVERT_MS=/ {split($1,key,"="); early=key[2]+0; requests++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SCENE_REPAINTED_CRTCS=2$/ {repainted=NR; repaints++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=/ {
      split($1,key,"="); if (key[2]<first) {acked[key[2]]=NR; ack_count[key[2]]++}
    }
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=11 / {next_frame=NR}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2$/ {adopted=NR; adoptions++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true$/ {handoff=NR; handoffs++}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=11$/ {kept_a=NR}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=12$/ {kept_b=NR}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEARDOWN_CRTCS=2$/ {teardown=NR}
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ATOMIC_CONSOLE_RESTORE_CRTCS=2$/ {console=NR}
    END {
      if (manual==2) {
        settled=(adoptions==1 && !restores && !repaints && !requests && !timeouts &&
            latest<adopted && handoffs==1 && adopted<handoff && handoff<next_frame && next_frame<kept_a &&
            kept_a<kept_b && kept_b<teardown && teardown<console)
      } else {
        if (manual==1) good_time=(requests==1 && !timeouts && early>0 && early<20000)
        else good_time=(timeouts==1 && !requests && elapsed>=50000 && elapsed<=56000)
        settled=(restores==1 && repaints==1 && restore_cohorts==1 && !adoptions && !handoffs &&
            latest<restore_cohort && restore_cohort<restored &&
            restored<repainted && repainted<next_frame && good_time)
      }
      wanted=11-first
      for (head in flips) {heads++; if (flips[head]!=wanted || distinct[head]!=2) bad=1}
      for (i=1;i<first;i++) {
        if (ack_count[i]!=1 || (i>1 && acked[i-1]>=acked[i])) bad=1
      }
      if (first==3) ordered=(candidate_cohort<acked[2] && acked[2]<fresh[first])
      else ordered=(acked[first-1]<candidate && candidate_cohort<fresh[first])
      exit !(applies==1 && live_frames==wanted && !bad && heads==2 && owned_pairs==1 &&
        candidate_cohorts==1 && candidate<candidate_cohort && ordered && settled)
    }
  ' "$dir/server.log" || fatal 'native_xdg_multihead_live_mode_roundtrip_or_client_resume_failed'
  fi
  grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=candidate viewport=$candidate_viewport" "$dir/server.log" &&
    grep -Fqx "MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=candidate right_x=$candidate_seam before_frame=$first_candidate" "$dir/client.log" ||
    fatal 'native_xdg_multihead_wayland_candidate_mode_and_origin_missing'
  if [[ "$manual" == 2 ]]; then
    grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_KEEP=true' "$dir/server.log" &&
      { [[ "$late" == REPEAT_KEEP_RESTORE ]] ||
        grep -Fqx "MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=kept right_x=$candidate_seam before_frame=11" "$dir/client.log"; } ||
      fatal 'native_xdg_multihead_wayland_kept_mode_and_origin_missing'
    if [[ "$side" == secondary ]]; then
      grep -Fqx 'MELANIA_QEMU_XDG_SECONDARY_ONLY_KEEP_SAME_PROXIES=true' "$dir/client.log" ||
        fatal 'secondary_selection_did_not_preserve_primary_and_same_wayland_proxies'
    fi
  else
    local restored_seam=1280
    if [[ "$translated" == YES_DISPOSABLE_QEMU ]]; then restored_seam=1344; fi
    grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=restored viewport=$restored_viewport" "$dir/server.log" &&
      grep -Fqx "MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT=restored right_x=$restored_seam before_frame=11" "$dir/client.log" ||
      fatal 'native_xdg_multihead_wayland_restored_mode_and_origin_missing'
  fi
  fi
  if [[ "$half_settlement" != no ]]; then
    local gtk_half_marker settled_angle=0
    case "$half_settlement" in
      keep) gtk_half_marker=KEPT; settled_angle=$preview_angle ;;
      revert) gtk_half_marker=REVERTED ;;
      expire) gtk_half_marker=EXPIRED ;;
      *) fatal 'invalid_live_half_turn_settlement' ;;
    esac
    grep -Fqx "MELANIA_QEMU_GTK_NATIVE_HALF_TURN_${gtk_half_marker}=true" "$dir/mode-control.log" &&
      grep -Fqx "MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=$preview_angle before_frame=5" "$dir/client.log" &&
      grep -Fqx "MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=$settled_angle before_frame=11" "$dir/client.log" ||
      fatal 'live_half_turn_gtk_or_same_wayland_globals_missing'
    if [[ "$portrait" != no ]]; then
      local wire=$((360-preview_angle)) final_wire=0
      if [[ "$half_settlement" == keep ]]; then final_wire=$wire; fi
      grep -Fqx "MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=$wire before_frame=5" "$dir/client.log" &&
        grep -Fqx "MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE=$final_wire before_frame=11" "$dir/client.log" ||
        fatal 'live_portrait_wire_transform_did_not_match_raw_projection'
    fi
    awk -v settle="$half_settlement" -v angle="$preview_angle" -v orientation="orientation=Degrees$preview_angle" '
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_SELECTED / {
        split($2,id,"="); if (id[2]+0<1 || $3!="from=0" || $4!=("to=" angle)) bad=1
        right=id[2]; select_line=NR; selects++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRONT / {
        split($2,id,"="); split($3,f,"="); if (id[2]!=right || f[2]+0<1 || $4!=orientation) bad=1
        first=f[2]; painted=NR; paints++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_KERNEL / {
        split($2,id,"="); split($3,c,"="); split($4,f,"=")
        if (id[2]!=right || c[2]+0<1 || f[2]!=first || $5!="plane=Normal") bad=1
        crtc=c[2]; presented=NR; receipts++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRAME / {
        split($2,s,"="); split($3,id,"="); split($4,f,"=")
        if (s[2]<5 || s[2]>10 || id[2]!=right || f[2]+0<1 || frame || $5!=orientation) bad=1
        frame=s[2]; front=f[2]; matched=0
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_FRAME_FLIP / {
        split($2,id,"="); split($3,c,"="); split($4,f,"=")
        if (id[2]==right) {if (!frame || matched || c[2]!=crtc || f[2]!=front) bad=1; matched++}
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=/ {
        split($1,s,"="); if (!matched || frame!=s[2] || seen[frame]++) bad=1
        frame=0; matches++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORE_COHORT=true$/ {restore=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true$/ {handoff=NR}
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_KEPT_PIXELS / {
        split($2,id,"="); split($3,f,"=")
        if (id[2]!=right || f[2]+0<1 || $4!=orientation || kept_paint) bad=1
        kept_fb=f[2]; kept_paint=NR
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence=12 / {
        if (settle=="keep") {
          split($3,id,"="); split($4,f,"=")
          if (id[2]!=right || f[2]!=kept_fb || !kept_paint) bad=1
          postpixels=NR
        }
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=12 / {
        if (settle=="keep") {
          split($4,id,"="); split($5,c,"="); split($6,f,"=")
          if (id[2]!=right || c[2]!=crtc || f[2]!=kept_fb || !postpixels) bad=1
          postflip=NR
        }
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE=12$/ {past_deadline=NR}
      END {
        if (settle=="keep") {
          settled=(!restore && presented<handoff && handoff<kept_paint &&
              kept_paint<postpixels && postpixels<postflip && postflip<past_deadline)
        } else {
          settled=(presented<restore && !handoff && !kept_paint && !past_deadline)
        }
        exit !(selects==1 && paints==1 && receipts==1 && !frame && !bad && settled &&
          select_line<painted && painted<presented && matches==6)
      }
    ' "$dir/server.log" || fatal 'live_half_turn_samples_not_tied_to_the_exact_right_framebuffers'
    if [[ "$portrait" != no ]]; then
      report "MELANIA_QEMU_GTK_NATIVE_LIVE_PORTRAIT_${preview_angle}_${gtk_half_marker}=true"
    else
      report "MELANIA_QEMU_GTK_NATIVE_HALF_TURN_VISIBLE_AND_${gtk_half_marker}=true"
    fi
  fi
  verify_persistent_exit_order "$dir/server.log"
  local -a modes=()
  mapfile -t modes < <(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=[0-9][0-9]* //p' "$dir/server.log")
  [[ "${#modes[@]}" == 2 ]] || fatal 'native_xdg_multihead_two_kernel_modes_missing'
  local mode
  for mode in "${modes[@]}"; do
    grep -Fqx "MELANIA_QEMU_XDG_SHM_MULTIHEAD_CLIENT_MODE $mode" "$dir/client.log" ||
      fatal 'native_xdg_multihead_client_refresh_mismatch'
  done
  for sequence in $(seq 1 12); do
    [[ "$(grep -c "^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=$sequence " "$dir/server.log" || true)" == 1 ]] ||
      fatal "native_xdg_multihead_missing_kernel_receipt_$sequence"
    grep -Fq "MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=$sequence window=" "$dir/client.log" ||
      fatal "native_xdg_multihead_missing_real_callback_$sequence"
  done
  awk '
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence=/ {
      split($2,s,"="); if (pixels[s[2]]) bad=1
      pixels[s[2]]=NR; sampled_connector[s[2]]=$3; sampled_fb[s[2]]=$4
    }
    /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=/ {
      split($2,s,"="); if (s[2]>=1 && s[2]<=12) {
        i=s[2]%2
        if (!head[i]) {head[i]=$4; crtc[i]=$5}
        if (head[i]!=$4 || crtc[i]!=$5 || !pixels[s[2]] || pixels[s[2]]>=NR ||
            sampled_connector[s[2]]!=$4 || sampled_fb[s[2]]!=$6) bad=1
      }
    }
    END {exit !(head[0] && head[1] && head[0]!=head[1] && crtc[0]!=crtc[1] && !bad)}
  ' "$dir/server.log" || fatal 'native_xdg_multihead_clients_did_not_present_on_distinct_crtcs'
  if ((rotation_degrees!=0)); then
    # Wayland advertises how the surface is oriented; the software
    # mapping that places upright pixels on raw scanout is its inverse.
    local protocol_degrees=$((360-rotation_degrees))
    grep -Fqx "MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_TRANSFORM_${protocol_degrees}=true" "$dir/client.log" ||
      fatal 'rotated_right_wayland_metadata_missing'
    awk '
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_VISIBLE / {
        split($2,s,"="); split($3,c,"="); split($4,f,"=")
        if (s[2]<2 || s[2]>12 || s[2]%2 || !c[2] || !f[2] ||
            expected[s[2]] || (right && right!=c[2])) bad=1
        right=c[2]
        expected[s[2]]=c[2] ":" f[2]; rotated[s[2]]=NR; total++
      }
      /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT / {
        split($2,s,"="); split($4,c,"="); split($6,f,"=")
        if (s[2]>=2 && s[2]<=12 && s[2]%2==0) {
          if (expected[s[2]]!=(c[2] ":" f[2]) || rotated[s[2]]>=NR) bad=1
          seen[s[2]]++
        } else if (s[2]==14) {
          # The second window has closed by frame 14. It must repaint
          # the same right CRTC but has no remaining client pixel to sample.
          if (c[2]!=right || !f[2] || NR<=rotated[12]) bad=1
          withdrawal++
        }
      }
      END {
        for (i=2;i<=12;i+=2) if (seen[i]!=1) bad=1
        exit !(total==6 && withdrawal==1 && !bad)
      }
    ' "$dir/server.log" || fatal 'rotated_right_framebuffers_not_presented_to_owned_output'
    report 'MELANIA_QEMU_XDG_SHM_MULTIHEAD_ROTATED_RIGHT_VISIBLE_PASS=true'
    if ((rotation_degrees!=180)); then
      local angle="Degrees$rotation_degrees"
      grep -Fxq "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PORTRAIT_BOOT orientation=$angle logical=512x683 mode=1024x768 refresh_millihz=60004" "$dir/server.log" ||
        fatal 'portrait_boot_changed_raw_mode_or_fractional_extent'
      grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_INTERACTION_VIEWPORT=1792x683' "$dir/server.log" ||
        fatal 'portrait_boot_desktop_viewport_not_verified'
      awk -v orientation="orientation=$angle" '
        /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PORTRAIT_QUADRANTS / {
          split($2,s,"="); if (s[2]<2 || s[2]>12 || s[2]%2 || expected[s[2]] || $5!=orientation) bad=1
          expected[s[2]]=$3 ":" $4; line[s[2]]=NR
        }
        /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT / {
          split($2,s,"=")
          if (s[2]>=2 && s[2]<=12 && s[2]%2==0) {
            if (expected[s[2]]!=($4 ":" $6) || line[s[2]]>=NR) bad=1
            seen[s[2]]++
          }
        }
        END {
          for (i=2;i<=12;i+=2) if (seen[i]!=1) bad=1
          exit !(seen[12] && !bad)
        }
      ' "$dir/server.log" || fatal 'portrait_quadrants_not_tied_to_real_right_scanout'
      report "MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_PORTRAIT_${rotation_degrees}_VISIBLE_PASS=true"
    fi
  fi
  if [[ "$mixed" == 1 ]]; then
    grep -Fqx 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$dir/client.log" ||
      fatal 'native_xdg_multihead_distinct_fractional_preferences_missing'
    for sequence in 4 6 8 10 12; do
      grep -Fqx "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_DENSE sequence=$sequence scale120=180 source=540x336 logical=360x224" "$dir/server.log" ||
        fatal "native_xdg_multihead_high_density_sample_missing_$sequence"
    done
    report 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE_PASS=true'
    if [[ "$half_settlement" == keep ]]; then
      # In the prior failure, the initial rotated frame reached the kernel
      # but recapturing the first fresh preview frame discarded the scale.
      awk '
        /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_SELECTED / {split($2,c,"="); right=c[2]}
        /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PREVIEW_RECAPTURE / {
          split($2,g,"="); split($3,c,"="); split($4,s,"=")
          if (g[2]<5 || g[2]>10 || seen[g[2],c[2]]++ || right+0==0 ||
              (c[2]==right && s[2]!=180) || (c[2]!=right && s[2]!=120)) bad=1
          if (c[2]==right) dense[g[2]]++; else one[g[2]]++
        }
        END {
          for (i=5;i<=10;i++) if (dense[i]!=1 || one[i]!=1) bad=1
          exit !(right && !bad)
        }
      ' "$dir/server.log" || fatal 'live_mixed_half_turn_preview_lost_per_head_scale'
      if [[ "$portrait" == 90 ]]; then
        grep -Eq '^MELANIA_NATIVE_XDG_SHM_REJECTED_PAINT_PINNED_FRONTS=2 first=[0-9]+ failing=[0-9]+$' "$dir/server.log" ||
          fatal 'second_head_paint_failure_changed_the_installed_fronts'
        awk '
          /^MELANIA_NATIVE_XDG_SHM_TYPED_EGL_RETRY sequence=3 pinned_fronts=2 injected=true$/ { count++; retry=NR }
          /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=3 / { resumed=NR }
          /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=4 / { sibling=NR }
          END { exit !(count==1 && retry<resumed && resumed<sibling) }
        ' "$dir/server.log" || fatal 'typed_egl_retry_did_not_restore_two_real_following_frames'
      fi
      grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEXTURES_FRESH=12 uploads=1 bytes=725760' "$dir/server.log" ||
        fatal 'live_mixed_half_turn_missing_dense_physical_raster_after_deadline'
      report 'MELANIA_QEMU_GTK_NATIVE_MIXED_HALF_TURN_KEPT=true'
    fi
  else
    report 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_12_CALLBACKS_PASS=true'
  fi
)

run_bound_absolute_probe() (
  local first=/sys/class/drm/card0-Virtual-1 second=/sys/class/drm/card0-Virtual-2
  local rule=/run/udev/rules.d/99-melania-qemu-absolute-output.rules ev tablet='' name
  [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'bound_absolute_requires_the_disposable_one_head_console'
  for ev in /sys/class/input/event*; do
    name="$(cat "$ev/device/name" 2>/dev/null || true)"
    if [[ "$name" == *QEMU*USB*Tablet* ]]; then
      [[ -z "$tablet" ]] || fatal 'ambiguous_qemu_usb_tablet'
      tablet="$ev"
    fi
  done
  [[ "${tablet##*/}" =~ ^event[0-9]+$ && ! -e "$rule" && ! -L "$rule" ]] ||
    fatal 'bound_absolute_tablet_or_private_rule_invalid'
  mkdir -p /run/udev/rules.d
  trap 'rm -f -- "$rule"; udevadm control --reload-rules || true; udevadm trigger --action=add --subsystem-match=input --sysname-match="${tablet##*/}" || true; printf "%s\n" detect > "$second/status" || true' EXIT
  printf 'SUBSYSTEM=="input", KERNEL=="%s", ENV{MELANIA_ABSOLUTE_OUTPUT}="Virtual-2"\n' "${tablet##*/}" > "$rule"
  udevadm control --reload-rules
  udevadm trigger --action=add --subsystem-match=input --sysname-match="${tablet##*/}"
  udevadm settle --timeout=10
  udevadm info --query=property --path="$(readlink -f "$tablet")" |
    grep -Fxq 'MELANIA_ABSOLUTE_OUTPUT=Virtual-2' || fatal 'udev_did_not_bind_virtual_tablet'
  printf '%s\n' on > "$second/status"
  run_native_xdg_multihead_shm_probe 1 0 ipc primary no no YES_DISPOSABLE_QEMU_270 no YES_DISPOSABLE_QEMU
  printf '%s\n' detect > "$second/status"
  for _ in $(seq 1 50); do
    [[ "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] && break
    sleep .1
  done
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == disconnected &&
     "$(cat "$second/enabled")" == disabled ]] || fatal 'bound_absolute_console_not_restored'
  report 'MELANIA_QEMU_FOCUSED_BOUND_ABSOLUTE_PASS=true'
)

# QEMU boots with exactly one connected head. The KMS fixture needs
# Virtual-2 connected but not yet bound to a CRTC before the server starts.
run_preview_hot_unplug_probe() (
  local first=/sys/class/drm/card0-Virtual-1 second=/sys/class/drm/card0-Virtual-2
  local link virtio_bound=0
  for link in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
    if [[ -L "$link" && "$(basename "$(readlink -f "$link")")" == virtio_gpu ]]; then
      virtio_bound=1
    fi
  done
  [[ "$EUID" == 0 && "$virtio_bound" == 1 && -w "$second/status" &&
     "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'preview_unplug_expected_virtio_single_head_baseline_missing'
  trap 'printf "%s\n" detect > "$second/status" || true' EXIT
  printf '%s\n' on > "$second/status" || fatal 'preview_unplug_virtual_connect_failed'
  for _ in $(seq 1 50); do
    [[ "$(cat "$second/status")" == connected ]] && break
    sleep .1
  done
  [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'preview_unplug_second_virtual_output_not_ready'
  report 'MELANIA_QEMU_PREVIEW_UNPLUG_SECOND_CONNECTED_UNUSED=true'
  run_native_xdg_multihead_shm_probe "${2:-0}" 0 ipc primary no no no no no no "${1:-YES_DISPOSABLE_QEMU}"
)

run_translated_preview_revert_probe() (
  local first=/sys/class/drm/card0-Virtual-1 second=/sys/class/drm/card0-Virtual-2
  local link virtio_bound=0
  for link in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
    if [[ -L "$link" && "$(basename "$(readlink -f "$link")")" == virtio_gpu ]]; then virtio_bound=1; fi
  done
  [[ "$EUID" == 0 && "$virtio_bound" == 1 && -w "$second/status" &&
     "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'translated_preview_requires_isolated_one_active_virtio_console'
  # Connect the spare only for bootstrap. Never force it off: post-Revert
  # shutdown independently restores the console while it stays connected.
  printf '%s\n' on > "$second/status" || fatal 'translated_preview_virtual_bootstrap_failed'
  for _ in $(seq 1 50); do
    [[ "$(cat "$second/status")" == connected ]] && break
    sleep .1
  done
  [[ "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'translated_preview_spare_not_connected_unused'
  run_native_xdg_multihead_shm_probe 0 1 ipc primary no no no no no no no no YES_DISPOSABLE_QEMU
  [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
     "$(cat "$second/status")" == connected && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'translated_preview_console_or_connected_spare_not_restored'
  report 'MELANIA_QEMU_TRANSLATED_PREVIEW_REVERT_PASS=true'
)

run_dual_output_probe() (
  local first=/sys/class/drm/card0-Virtual-1
  local second=/sys/class/drm/card0-Virtual-2
  local log driver_path driver=unknown virtio_bound=0 restored=0
  # virtio_gpu allocates the DRM device against vdev->dev.parent. Its
  # card's direct Linux driver can therefore be virtio-pci, while the
  # actual GPU is bound on the card's virtio child.
  for driver_path in /sys/class/drm/card0/device/driver /sys/class/drm/card0/device/virtio*/driver; do
    [[ -L "$driver_path" ]] || continue
    driver="$(basename "$(readlink -f "$driver_path")")"
    report "MELANIA_QEMU_DUAL_OUTPUT_DRIVER=${driver}"
    if [[ "$driver" == virtio_gpu ]]; then virtio_bound=1; fi
  done
  if ((virtio_bound==0)) || [[ ! -r "$first/enabled" || ! -w "$second/status" ]]; then
    for driver_path in /sys/class/drm/card0-*; do
      [[ -d "$driver_path" ]] || continue
      report "MELANIA_QEMU_DUAL_OUTPUT_CONNECTOR=$(basename "$driver_path")"
    done
    fatal 'dual_output_guest_virtio_connector_inventory_missing'
  fi
  [[ "$(cat "$first/status")" == connected && "$(cat "$second/status")" == disconnected &&
      "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'dual_output_guest_expected_one_head_baseline_missing'
  log="$(mktemp -t melania-dual-output-XXXXXX)"
  trap 'if ((restored==0)) && [[ "${MELANIA_QEMU_DUAL_REFRESH_TAGGED:-}" != YES_DISPOSABLE_QEMU &&
        "${MELANIA_QEMU_DUAL_REFRESH_ACTIVE_SELECTED:-}" != YES_DISPOSABLE_QEMU ]]; then printf "%s\n" detect > "$second/status" || true; fi; rm -f "$log"' EXIT
  local edid="${MELANIA_QEMU_DUAL_REFRESH_EDID:-}"
  local offers="${MELANIA_QEMU_DUAL_REFRESH_KERNEL_OFFERS:-}"
  if [[ -n "$offers" ]]; then
    [[ "$offers" == YES_DISPOSABLE_QEMU && -z "$edid" &&
       "${MELANIA_QEMU_DUAL_REFRESH_INVENTORY:-}" == YES_DISPOSABLE_QEMU ]] ||
      fatal 'invalid_explicit_dual_refresh_kernel_offers_scope'
    local left_hash
    left_hash="$(sha256sum < "$first/edid" | cut -d' ' -f1)"
    # Use the same non-modesetting sysfs connector force/reprobe and the same
    # right-only private host request; do not identify a right EDID payload.
    kernel_offers_probe() {
      MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
        MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU \
        timeout "$1" python3 /mnt/melania-native/qemu-native-refresh-probe.py "${@:2}"
    }
    kernel_offers_sample() {
      local label="$1" data
      data="$(kernel_offers_probe 5s --kernel-offers-boundary "$2")" ||
        fatal "dual_refresh_kernel_offers_${label}_not_proven"
      [[ "$(sha256sum < "$first/edid" | cut -d' ' -f1)" == "$left_hash" ]] ||
        fatal 'dual_refresh_kernel_offers_primary_edid_changed'
      report "MELANIA_QEMU_KERNEL_OFFERS_${label}=$data"
    }
    kernel_offers_sample ORIGINAL closed
    printf '%s\n' on > "$second/status" || fatal 'kernel_offers_stock_reprobe_failed'
    kernel_offers_sample STOCK stock
    printf '%s\n' off > "$second/status" || fatal 'kernel_offers_right_force_off_failed'
    kernel_offers_sample ARMED closed
    kernel_offers_probe 12s --wait-right-kernel-notification "$left_hash" ||
      fatal 'kernel_offers_right_notification_missing'
    kernel_offers_sample NOTIFIED closed
    printf '%s\n' on > "$second/status" || fatal 'kernel_offers_changed_reprobe_failed'
    kernel_offers_sample CHANGED changed
    case "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}" in
      YES_DISPOSABLE_QEMU)
        run_native_xdg_multihead_shm_probe 0 0 ipc primary no no no no no no no YES_DISPOSABLE_QEMU
        kernel_offers_sample AFTER_WORKER changed ;;
      '') ;;
      *) fatal 'invalid_explicit_dual_refresh_active_scope' ;;
    esac
    printf '%s\n' off > "$second/status" || fatal 'kernel_offers_reset_force_off_failed'
    kernel_offers_sample RESET_ARMED closed
    kernel_offers_probe 12s --wait-right-kernel-reset "$left_hash" ||
      fatal 'kernel_offers_reset_notification_missing'
    printf '%s\n' on > "$second/status" || fatal 'kernel_offers_restored_reprobe_failed'
    kernel_offers_sample RESTORED stock
    printf '%s\n' detect > "$second/status" || fatal 'kernel_offers_console_restore_failed'
    kernel_offers_sample FINAL closed
    restored=1
    report 'MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true'
    return 0
  fi
  if [[ "$edid" == YES_DISPOSABLE_QEMU ]]; then
    [[ "${MELANIA_QEMU_DUAL_REFRESH_INVENTORY:-}" == YES_DISPOSABLE_QEMU ]] ||
      fatal 'dual_refresh_EDID_fence_requires_exact_inventory'
    # Keep Virtual-2 unavailable to fbdev during QEMU's display notification.
    printf '%s\n' off > "$second/status" || fatal 'dual_refresh_right_force_off_failed'
  elif [[ -z "$edid" ]]; then
    printf '%s\n' on > "$second/status" || fatal 'dual_output_virtual_connect_failed'
    [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == connected &&
       "$(cat "$second/enabled")" == disabled ]] ||
      fatal 'dual_output_guest_connected_inactive_baseline_missing'
  else
    fatal 'invalid_explicit_dual_refresh_EDID_scope'
  fi
  if [[ "${MELANIA_QEMU_DUAL_REFRESH_INVENTORY:-}" == YES_DISPOSABLE_QEMU ]]; then
    local left_hash='' right_hash=''
    if [[ "$edid" == YES_DISPOSABLE_QEMU ]]; then
      local before after reopened
      edid_ownership() {
        MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
          MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU timeout 5s \
          python3 /mnt/melania-native/qemu-native-refresh-probe.py --edid-ownership-boundary "$1"
      }
      before="$(edid_ownership closed)" || fatal 'dual_refresh_unowned_baseline_not_proven'
      left_hash="$(sha256sum < "$first/edid" | cut -d' ' -f1)"
      right_hash="$(sha256sum < "$second/edid" | cut -d' ' -f1)"
      report "MELANIA_QEMU_VIRTUAL_EDID_BEFORE_OWNERSHIP=$before"
      MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
        MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU timeout 12s \
        python3 /mnt/melania-native/qemu-native-refresh-probe.py --wait-right-kernel-notification "$left_hash" ||
          fatal 'dual_refresh_pinned_right_notification_missing'
      after="$(edid_ownership closed)" || fatal 'dual_refresh_right_not_unowned_after_hotplug'
      report "MELANIA_QEMU_VIRTUAL_EDID_AFTER_OWNERSHIP=$after"
      [[ "$after" == "$before" ]] || fatal 'dual_refresh_primary_scanout_changed_during_notification'
      printf '%s\n' on > "$second/status" || fatal 'dual_refresh_right_force_on_failed'
      reopened="$(edid_ownership open)" || fatal 'dual_refresh_right_not_unowned_before_worker'
      report "MELANIA_QEMU_VIRTUAL_EDID_REOPENED_OWNERSHIP=$reopened"
      [[ "$reopened" == "$before" &&
         "$(sha256sum < "$first/edid" | cut -d' ' -f1)" == "$left_hash" ]] ||
        fatal 'dual_refresh_primary_scanout_changed_at_worker_handoff'
      MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
        MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU timeout 5s \
        python3 /mnt/melania-native/qemu-native-refresh-probe.py --verify-secondary-edid "$left_hash" "$right_hash" ||
          fatal 'dual_refresh_right_raw_edid_not_verified_after_unowned_reprobe'
      [[ "$(edid_ownership open)" == "$before" ]] ||
        fatal 'dual_refresh_right_ownership_changed_before_worker'

    fi
    run_native_xdg_multihead_shm_probe 0 0 ipc primary no no no no no no no YES_DISPOSABLE_QEMU
    printf '%s\n' detect > "$second/status" || fatal 'dual_refresh_inventory_disconnect_restore_failed'
    if [[ "$edid" == YES_DISPOSABLE_QEMU ]]; then
      report 'MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RESET=true'
      for _ in $(seq 1 100); do
        [[ "$(cat "$second/status")" == disconnected &&
           "$(sha256sum < "$second/edid" | cut -d' ' -f1)" == "$right_hash" ]] && break
        sleep .1
      done
      [[ "$(sha256sum < "$first/edid" | cut -d' ' -f1)" == "$left_hash" &&
         "$(sha256sum < "$second/edid" | cut -d' ' -f1)" == "$right_hash" ]] ||
        fatal 'dual_refresh_original_EDID_bytes_not_restored'
      report 'MELANIA_QEMU_VIRTUAL_EDID_STOCK_RESTORED=true'
    fi
    for _ in $(seq 1 50); do
      [[ "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] && break
      sleep .1
    done
    [[ "$(cat "$first/status")" == connected && "$(cat "$first/enabled")" == enabled &&
       "$(cat "$second/status")" == disconnected && "$(cat "$second/enabled")" == disabled ]] ||
      fatal 'dual_refresh_inventory_console_not_restored'
    restored=1
    report 'MELANIA_QEMU_DUAL_REFRESH_INVENTORY_COMPLETE=true'
    return 0
  fi
  # First, have a read-only libseat owner observe a real kernel connector
  # transition. Its lease must close before reconnect and the KMS proof.
  local observer watcher observer_status=0 watcher_status=0
  MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_OBSERVE_VIRTUAL_DISCONNECT=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 16s "$binary" \
      --experimental-multi-output-gbm-kms < /dev/tty1 > "$log" 2>&1 &
  observer=$!
  (
    for _ in $(seq 1 100); do
      if grep -Eq '^MELANIA_NATIVE_VIRTUAL_DISCONNECT_ARMED connector=[0-9]+$' "$log"; then
        printf '%s\n' off > "$second/status" || exit 1
        [[ "$(cat "$second/status")" == disconnected &&
           "$(cat "$second/enabled")" == disabled ]]
        exit $?
      fi
      sleep .1
    done
    exit 1
  ) &
  watcher=$!
  wait "$watcher" || watcher_status=$?
  wait "$observer" || observer_status=$?
  cat "$log"
  ((watcher_status==0 && observer_status==0)) ||
    fatal "dual_output_virtual_disconnect_observer_${observer_status}_${watcher_status}"
  [[ "$(grep -Ec '^MELANIA_NATIVE_VIRTUAL_DISCONNECT_OBSERVED connector=[0-9]+ primary=[0-9]+$' "$log")" == 1 &&
     "$(grep -Fxc 'MELANIA_NATIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true' "$log")" == 1 ]] ||
    fatal 'dual_output_virtual_disconnect_verified_receipt_missing'
  printf '%s\n' on > "$second/status" || fatal 'dual_output_virtual_reconnect_failed'
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == connected &&
     "$(cat "$second/enabled")" == disabled ]] || fatal 'dual_output_virtual_reconnect_baseline_missing'
  # Repeat with Virtual-2 genuinely scanning out an owned framebuffer.
  # Do not restore/reuse that old lease after the connector disappears.
  observer_status=0
  watcher_status=0
  MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_BOOTSTRAP_SECONDARY=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_OBSERVE_ACTIVE_DISCONNECT=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_REPLAY_ACTIVE_DISCONNECT_SCENE=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 24s "$binary" \
      --experimental-multi-output-gbm-kms < /dev/tty1 > "$log" 2>&1 &
  observer=$!
  (
    for _ in $(seq 1 100); do
      if grep -Eq '^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_ARMED connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$' "$log"; then
        [[ "$(cat "$second/enabled")" == enabled ]] || exit 1
        printf '%s\n' off > "$second/status" || exit 1
        [[ "$(cat "$second/status")" == disconnected ]] || exit 1
        break
      fi
      sleep .1
    done
    for _ in $(seq 1 80); do
      if grep -Fqx 'MELANIA_NATIVE_HOTPLUG_SURVIVOR_LEASE_CLOSED=true' "$log"; then
        [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == disconnected &&
           "$(cat "$second/enabled")" == disabled ]] || exit 2
        printf '%s\n' on > "$second/status" || exit 3
        exit 0
      fi
      sleep .1
    done
    exit 1
  ) &
  watcher=$!
  wait "$watcher" || watcher_status=$?
  wait "$observer" || observer_status=$?
  cat "$log"
  ((watcher_status==0 && observer_status==0)) ||
    fatal "dual_output_active_disconnect_observer_${observer_status}_${watcher_status}"
  [[ "$(grep -Ec '^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_OBSERVED connector=[0-9]+ primary=[0-9]+ old_fb_bound=(true|false)$' "$log")" == 1 &&
     "$(grep -Fxc 'MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true' "$log")" == 1 ]] ||
    fatal 'dual_output_active_disconnect_verified_receipt_missing'
  # Both independent scanout passes must be on the process that held
  # the old scene. The guest supplies no pixels or retained state.
  awk '
    /^MELANIA_NATIVE_MULTI_OUTPUT_GPU_PROOF_PASS outputs=2$/ { if (!armed) before=NR; else after=NR }
    /^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_ARMED / { armed=NR }
    /^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_OBSERVED / { loss=NR }
    /^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true$/ { closed=NR }
    /^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_HELD / { held=NR; original=$3 }
    /^MELANIA_NATIVE_HOTPLUG_SURVIVOR_SCANOUT_ACK / { scan=NR }
    /^MELANIA_NATIVE_CONFIRMED_OUTPUT_SCENE generation=1 outputs=1 head=[0-9]+ scale120=120$/ { if (scan&&!survivor) handoff=NR }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_CLIENT_SHM / { shm=NR; first_surface=$4 }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_WITHDRAWN surface=[0-9]+ scale120=120$/ { withdraw=NR; withdrawn_surface=$2 }
    /^MELANIA_NATIVE_HOTPLUG_SURVIVOR_LEASE_CLOSED=true$/ { survivor=NR }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_RECONNECTED surface=[0-9]+ scale120=180$/ { reconnect=NR; reconnect_surface=$2 }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_COMMIT surface=[0-9]+$/ { commit=NR; commit_surface=$2 }
    /^MELANIA_NATIVE_HOTPLUG_CLIENT_REDRAW_KMS_ACK connector=[0-9]+ fb=framebuffer::Handle\([0-9]+\) generation=2$/ { redraw_ack=NR }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_DONE surface=[0-9]+ generation=2$/ { done=NR; done_surface=$2 }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_COMMIT surface=[0-9]+ generation=4$/ { span_commit=NR; span_surface=$2 }
    /^MELANIA_NATIVE_HOTPLUG_CLIENT_SPAN_KMS_ACK connector=[0-9]+ fb=framebuffer::Handle\([0-9]+\) generation=4$/ {
      if (!span_ack_first) span_ack_first=NR
      span_ack_last=NR; span_ack_count++; span_heads[$2]++; span_buffers[$3]++
    }
    /^MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_DONE surface=[0-9]+ generation=4$/ { span_done=NR; span_done_surface=$2 }
    /^MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_REPLAYED / { replay=NR; recovered=$3 }
    END { exit !(shm&&shm<before&&before<armed&&armed<loss&&loss<closed&&closed<held&&held<scan&&scan<handoff&&handoff<withdraw&&withdraw<survivor&&survivor<reconnect&&reconnect<commit&&commit<redraw_ack&&redraw_ack<done&&done<span_commit&&span_commit<span_ack_first&&span_ack_first<span_ack_last&&span_ack_last<span_done&&span_done<after&&after<replay&&first_surface==withdrawn_surface&&withdrawn_surface==reconnect_surface&&reconnect_surface==commit_surface&&commit_surface==done_surface&&done_surface==span_surface&&span_surface==span_done_surface&&span_ack_count==2&&length(span_heads)==2&&length(span_buffers)==2&&original==recovered) }
  ' "$log" || fatal 'dual_output_same_process_scene_replay_missing'
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == connected &&
     "$(cat "$second/enabled")" == disabled ]] || fatal 'dual_output_active_reconnect_baseline_missing'
  local status=0
  MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_BOOTSTRAP_SECONDARY=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_DUAL_MODE_TIMEOUT=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 80s "$binary" \
      --experimental-multi-output-gbm-kms < /dev/tty1 > "$log" 2>&1 &
  local preview_pid=$! preview_ipc_status=0
  probe_two_head_private_mode "$log" console || preview_ipc_status=$?
  wait "$preview_pid" || status=$?
  cat "$log"
  ((status==0 && preview_ipc_status==0)) || fatal "dual_output_atomic_mode_timeout_exit_${status}_${preview_ipc_status}"
  grep -Fqx 'MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_IPC_ACCEPTED=true' "$log" ||
    fatal 'dual_output_mode_choice_not_confirmed_by_private_IPC'
  grep -Fqx 'MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CATALOG_EXACT=true' "$log" ||
    fatal 'dual_output_mode_catalog_did_not_select_the_exact_timing'
  awk '
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CANDIDATE / {
      n++; modes[$2]=$5" "$6" "$7; route[$2]=$3; fb[$2]=$4
    }
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_VISIBLE outputs=2 timeout_seconds=50$/ {
      visible=NR; if (n!=2) bad=1
    }
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_NEXT_FLIP / {
      next_count++; if (!visible || m || !($2 in modes) || route[$2]!=$3 || fb[$2]==$4 || ($2 in nextfb)) bad=1
      nextfb[$2]=$4
    }
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_LAYOUT=2048x768$/ {
      if (!visible || next_count!=2 || m || geometry) bad=1
      geometry=NR
    }
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_ROLLBACK / {
      m++; if (!geometry || next_count!=2 || !($2 in nextfb) || route[$2]!=$3 ||
          fb[$2]==$4 || nextfb[$2]==$4 || restored[$2]++) bad=1
      if (modes[$2]!=$5" "$6" "$7) changed++
    }
    /^MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_TIMEOUT_RESTORED outputs=2 elapsed_ms=[0-9]+$/ {
      split($3, time, "=")
      if (!visible || m!=2 || time[2]<50000 || time[2]>56000) bad=1
      expired=NR
    }
    /^MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true$/ { detached=NR }
    END { exit !(n==2 && m==2 && changed==1 && visible<expired && expired<detached && !bad) }
  ' "$log" || fatal 'dual_output_atomic_mode_timeout_evidence_missing'
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'dual_output_atomic_mode_timeout_did_not_restore_console'
  status=0
  MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_MULTI_OUTPUT_REACQUIRE=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_VM_BOOTSTRAP_SECONDARY=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 30s "$binary" \
      --experimental-multi-output-gbm-kms < /dev/tty1 > "$log" 2>&1 || status=$?
  cat "$log"
  ((status==0)) || fatal "dual_output_gpu_probe_exit_$status"
  [[ "$(grep -Fxc 'MELANIA_NATIVE_MULTI_OUTPUT_GPU_PROOF_PASS outputs=2' "$log")" == 2 &&
     "$(grep -Fxc 'MELANIA_NATIVE_MULTI_OUTPUT_LIBSEAT_RELEASED=true' "$log")" == 2 ]] ||
    fatal 'dual_output_two_confirmed_acquisitions_missing'
  [[ "$(grep -Fxc 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_TEST_ONLY=true' "$log")" == 2 &&
     "$(grep -Fxc 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true' "$log")" == 2 ]] ||
    fatal 'dual_output_secondary_activation_or_restore_missing'
  grep -Fqx 'MELANIA_NATIVE_MULTI_OUTPUT_ACQUISITION_VERIFIED=2' "$log" ||
    fatal 'dual_output_second_rollback_missing'
  # Two acquisitions: 2+2+1 and 2+2+2+1. Evidence is emitted only after
  # the verified CRTC receipt matches the GBM BO sampled on that output.
  [[ "$(grep -Ec '^MELANIA_NATIVE_MULTI_OUTPUT_SCANOUT_PIXELS connector=[0-9]+ scale120=120 ' "$log")" == 5 &&
     "$(grep -Ec '^MELANIA_NATIVE_MULTI_OUTPUT_SCANOUT_PIXELS connector=[0-9]+ scale120=180 ' "$log")" == 7 ]] ||
    fatal 'dual_output_scanout_pixel_evidence_missing'
  [[ "$(grep -Ec '^MELANIA_NATIVE_MIXED_DPI_CONFIRMED_ASSIGNMENT generation=[0-9]+ head=[0-9]+ scale120=120 entered=2$' "$log")" == 1 &&
     "$(grep -Ec '^MELANIA_NATIVE_MIXED_DPI_CONFIRMED_ASSIGNMENT generation=[0-9]+ head=[0-9]+ scale120=180 entered=2$' "$log")" == 1 &&
     "$(grep -Ec '^MELANIA_NATIVE_MIXED_DPI_CONFIRMED_ASSIGNMENT generation=[0-9]+ head=[0-9]+ scale120=180 entered=1$' "$log")" == 5 ]] ||
    fatal 'dual_output_confirmed_window_scale_assignment_missing'
  [[ "$(grep -Ec '^MELANIA_NATIVE_RETAINED_LOGICAL_WITHDRAWAL_ACK connector=[0-9]+ ' "$log")" == 4 &&
     "$(grep -Ec '^MELANIA_NATIVE_RETAINED_LOGICAL_WITHDRAWAL_GPU_PASS surviving=[0-9]+ withdrawn=[0-9]+$' "$log")" == 2 ]] ||
    fatal 'dual_output_retained_logical_withdrawal_scanout_missing'
  run_native_xdg_multihead_shm_probe 0 0 ipc primary no no no no no YES_DISPOSABLE_QEMU
  run_native_xdg_multihead_shm_probe 0 1
  run_native_xdg_multihead_shm_probe 0 2
  run_native_xdg_multihead_shm_probe 1
  run_native_xdg_multihead_shm_probe 1 0 ipc primary no no YES_DISPOSABLE_QEMU
  run_native_xdg_multihead_shm_probe 1 0 ipc primary no no YES_DISPOSABLE_QEMU_90
  run_native_xdg_multihead_shm_probe 1 0 ipc primary no no YES_DISPOSABLE_QEMU_270
  printf '%s\n' detect > "$second/status" || fatal 'dual_output_virtual_disconnect_failed'
  restored=1
  for _ in $(seq 1 100); do
    [[ "$(cat "$second/enabled")" == disabled ]] && break
    sleep .1
  done
  [[ "$(cat "$first/enabled")" == enabled && "$(cat "$second/status")" == disconnected &&
      "$(cat "$second/enabled")" == disabled ]] ||
    fatal 'dual_output_one_head_baseline_not_restored'
  report 'MELANIA_QEMU_FOCUSED_DUAL_OUTPUT_PASS=true'
)


[[ "$(id -u)" == "0" ]] || fatal 'root_required_inside_disposable_guest'
vendor="$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)"
model="$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
[[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* || "$vendor $model" == *KVM* ]] ||
  fatal 'QEMU_DMI_required'
[[ -c /dev/tty1 && -c /dev/tty0 ]] || fatal 'real_Linux_virtual_console_missing'
[[ -c /dev/dri/card0 ]] || fatal 'virtual_DRM_card0_missing'
report 'MELANIA_QEMU_NATIVE_DRM_PRESENT=true'

mkdir -p /mnt/melania-native
mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_BIN /mnt/melania-native ||
  fatal 'signed-off_immutable_payload_ISO_unavailable'
binary=/mnt/melania-native/melania-native
[[ -f "$binary" ]] || fatal 'real_native_ELF_binary_missing'
file "$binary" || true
# A separately labelled diagnostic does not run the historical suite or
# emit its PASS marker. All original full-suite scenarios remain mandatory.
if [[ "${1:-}" == --translated-preview-revert-only || "${1:-}" == --preview-hot-unplug-only || "${1:-}" == --preview-survivor-only || "${1:-}" == --preview-survivor-mixed-only || "${1:-}" == --preview-rotate-removed-only || "${1:-}" == --preview-survivor-left-150-only || "${1:-}" == --direct-gpu-only || "${1:-}" == --retained-gpu-only ||
      "${1:-}" == --persistent-shm-resize-only || "${1:-}" == --persistent-dma-resize-only ||
      "${1:-}" == --native-xwayland-clipboard-only || "${1:-}" == --native-xwayland-multihead || "${1:-}" == --native-xwayland-mixed ||
      "${1:-}" == --prepared-vt-only || "${1:-}" == --idle-vt-only ||
      "${1:-}" == --gtk-display-only || "${1:-}" == --gtk-display-secondary-only || "${1:-}" == --gtk-display-late-only || "${1:-}" == --gtk-display-idle-only || "${1:-}" == --gtk-display-rearm-only || "${1:-}" == --gtk-display-repeat-only || "${1:-}" == --gtk-display-keep-followup-only || "${1:-}" == --gtk-display-half-turn-only || "${1:-}" == --gtk-display-half-turn-keep-only || "${1:-}" == --gtk-display-half-turn-mixed-keep-only || "${1:-}" == --gtk-display-half-turn-expiry-only || "${1:-}" == --gtk-display-half-turn-portrait-keep-only || "${1:-}" == --gtk-display-half-turn-portrait-expiry-only || "${1:-}" == --dual-output-only ||
      "${1:-}" == --pending-vt-only || "${1:-}" == --dual-idle-vt-only ||
      "${1:-}" == --gbm-shm-idle-vt-only || "${1:-}" == --direct-shm-only ||
      "${1:-}" == --direct-shm-idle-vt-only || "${1:-}" == --direct-shm-alt-boot ||
      "${1:-}" == --direct-shm-fractional || "${1:-}" == --bound-absolute-only ]]; then
  mkdir -p /run/melania-native-qemu
  chmod 0700 /run/melania-native-qemu
  systemctl start seatd || fatal 'seatd_not_available'
  [[ -S /run/seatd.sock ]] || fatal 'seatd_socket_unavailable'
  export LIBSEAT_BACKEND=seatd
  export XDG_RUNTIME_DIR=/run/melania-native-qemu
  export MELANIA_EXPERIMENTAL_SEAT=1
  export MELANIA_KMS_TEST_ONLY=YES_QEMU_VM
  unset DISPLAY WAYLAND_DISPLAY
  if [[ "$1" == --prepared-vt-only ]]; then
    run_prepared_vt_probe
    report 'MELANIA_QEMU_FOCUSED_PREPARED_VT_PASS=true'
  elif [[ "$1" == --idle-vt-only ]]; then
    run_prepared_vt_probe idle-loss
    report 'MELANIA_QEMU_FOCUSED_IDLE_VT_PASS=true'
  elif [[ "$1" == --translated-preview-revert-only ]]; then
    run_translated_preview_revert_probe
  elif [[ "$1" == --preview-hot-unplug-only ]]; then
    MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC=preview-hot-unplug run_preview_hot_unplug_probe
  elif [[ "$1" == --preview-survivor-only ]]; then
    run_preview_hot_unplug_probe SURVIVOR_DISPOSABLE_QEMU
  elif [[ "$1" == --preview-survivor-mixed-only ]]; then
    run_preview_hot_unplug_probe SURVIVOR_DISPOSABLE_QEMU 1
  elif [[ "$1" == --preview-rotate-removed-only ]]; then
    run_preview_hot_unplug_probe ROTATE_REMOVED_DISPOSABLE_QEMU
  elif [[ "$1" == --preview-survivor-left-150-only ]]; then
    run_preview_hot_unplug_probe DENSE_SURVIVOR_DISPOSABLE_QEMU 1
  elif [[ "$1" == --gtk-display-only ]]; then
    run_gtk_display_probe primary YES_DISPOSABLE_QEMU
  elif [[ "$1" == --gtk-display-secondary-only ]]; then
    run_gtk_display_probe secondary YES_DISPOSABLE_QEMU
  elif [[ "$1" == --gtk-display-late-only ]]; then
    run_gtk_display_probe primary YES_DISPOSABLE_QEMU
  elif [[ "$1" == --gtk-display-idle-only ]]; then
    run_gtk_display_probe primary no YES_DISPOSABLE_QEMU
  elif [[ "$1" == --gtk-display-rearm-only ]]; then
    run_gtk_display_probe primary REARM_AFTER_REVERT
  elif [[ "$1" == --gtk-display-repeat-only ]]; then
    run_gtk_display_probe primary REPEAT_RESTORE_KEEP
  elif [[ "$1" == --gtk-display-keep-followup-only ]]; then
    run_gtk_display_probe primary REPEAT_KEEP_RESTORE
  elif [[ "$1" == --gtk-display-half-turn-only ]]; then
    run_gtk_display_probe half-turn REARM_AFTER_REVERT
  elif [[ "$1" == --gtk-display-half-turn-keep-only ]]; then
    run_gtk_display_probe half-turn HALF_TURN_KEEP
  elif [[ "$1" == --gtk-display-half-turn-mixed-keep-only ]]; then
    MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC=gtk-half-turn-mixed-keep \
      run_gtk_display_probe half-turn HALF_TURN_KEEP no 1
  elif [[ "$1" == --gtk-display-half-turn-expiry-only ]]; then
    run_gtk_display_probe half-turn HALF_TURN_EXPIRES
  elif [[ "$1" == --gtk-display-half-turn-portrait-keep-only ]]; then
    run_gtk_display_probe half-turn HALF_TURN_KEEP no 1 90
  elif [[ "$1" == --gtk-display-half-turn-portrait-expiry-only ]]; then
    run_gtk_display_probe half-turn HALF_TURN_EXPIRES no 1 270
  elif [[ "$1" == --dual-output-only ]]; then
    run_dual_output_probe
  elif [[ "$1" == --bound-absolute-only ]]; then
    run_bound_absolute_probe
  elif [[ "$1" == --direct-shm-fractional ]]; then
    run_direct_shm_only_probe 1280x800 1
  elif [[ "$1" == --direct-shm-alt-boot ]]; then
    run_direct_shm_only_probe 1024x768
  elif [[ "$1" == --direct-shm-only ]]; then
    run_direct_shm_only_probe
    mode_preview_log="$(mktemp)"
    mode_preview_exit=0
    MELANIA_NATIVE_VM_MODE_PREVIEW=YES_DISPOSABLE_QEMU \
      timeout --signal=TERM --kill-after=3s 76s /mnt/melania-native/melania-native \
      --experimental-qemu-mode-preview < /dev/tty1 > "$mode_preview_log" 2>&1 || mode_preview_exit=$?
    cat "$mode_preview_log"
    ((mode_preview_exit==0)) || fatal "mode_preview_exit_${mode_preview_exit}"
    grep -Eq '^MELANIA_NATIVE_QEMU_MODE_PREVIEW_VISIBLE=[1-9][0-9]*x[1-9][0-9]* timeout_seconds=50$' "$mode_preview_log" ||
      fatal 'mode_preview_candidate_not_presented'
    awk '/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_TIMEOUT_RESTORED=/ {
      split($1, mode, "="); split($2, elapsed, "=")
      if (mode[2]=="1280x800" && elapsed[2] ~ /^[0-9]+$/ && elapsed[2]>=50000 && elapsed[2]<58000) restored++
    } END { exit(restored!=1) }' "$mode_preview_log" ||
      fatal 'mode_preview_missing_verified_50s_rollback'
    grep -Fqx 'MELANIA_NATIVE_QEMU_MODE_PREVIEW_CONSOLE_RESTORED=true' "$mode_preview_log" ||
      fatal 'mode_preview_console_not_restored'
    rm -f "$mode_preview_log"
    report 'MELANIA_QEMU_FOCUSED_MODE_PREVIEW_PASS=true'
    run_direct_mode_preview_choice USR1
    run_direct_mode_preview_choice USR2
    report 'MELANIA_QEMU_FOCUSED_MODE_PREVIEW_CHOICES_PASS=true'
  elif [[ "$1" == --direct-shm-idle-vt-only ]]; then
    run_prepared_vt_probe direct-shm-idle-loss
    report 'MELANIA_QEMU_FOCUSED_DIRECT_SHM_IDLE_VT_PASS=true'
  elif [[ "$1" == --gbm-shm-idle-vt-only ]]; then
    run_prepared_vt_probe gbm-shm-idle-loss
    report 'MELANIA_QEMU_FOCUSED_GBM_SHM_IDLE_VT_PASS=true'
  elif [[ "$1" == --dual-idle-vt-only ]]; then
    run_prepared_vt_probe dual-idle-loss
    report 'MELANIA_QEMU_FOCUSED_DUAL_IDLE_VT_PASS=true'
  elif [[ "$1" == --pending-vt-only ]]; then
    run_prepared_vt_probe pending-loss
    report 'MELANIA_QEMU_FOCUSED_PENDING_VT_PASS=true'
  elif [[ "$1" == --persistent-shm-resize-only ]]; then
    run_persistent_resize_probe shm
  elif [[ "$1" == --persistent-dma-resize-only ]]; then
    run_persistent_resize_probe dmabuf
  elif [[ "$1" == --native-xwayland-clipboard-only ]]; then
    run_native_xwayland_clipboard_probe
  elif [[ "$1" == --native-xwayland-multihead ]]; then
    run_native_xwayland_clipboard_probe 1
  elif [[ "$1" == --native-xwayland-mixed ]]; then
    run_native_xwayland_clipboard_probe 2
  elif [[ "$1" == --retained-gpu-only ]]; then
    run_retained_gpu_probe
    run_persistent_direct_gpu_probe
    run_mixed_retained_gpu_probe
    run_shm_context_recovery_probe
    run_mixed_context_recovery_probe
    report 'MELANIA_QEMU_FOCUSED_RETAINED_GPU_PASS=true'
  else
    run_direct_gpu_probe
    report 'MELANIA_QEMU_FOCUSED_DIRECT_GPU_PASS=true'
  fi
  exit 0
fi

# Only the long suite requires this post-provisioning budget. Report a
# failed rootfs grow or incomplete dpkg transaction as infrastructure, not
# as a GPU startup failure after several minutes of rendering.
root_free_kib="$(df -Pk -- /var/tmp | awk 'NR==2 {print $4}')"
[[ "$root_free_kib" =~ ^[0-9]+$ ]] && ((root_free_kib >= 1048576)) ||
  fatal "full_guest_insufficient_storage_kib=${root_free_kib:-unknown}"
if ! package_audit="$(dpkg --audit)" || [[ -n "$package_audit" ]]; then
  report "$package_audit"
  fatal 'full_guest_packages_not_configured'
fi
report "MELANIA_QEMU_FULL_GUEST_STORAGE_READY_KIB=$root_free_kib"


# Stage83C: no GTK app is launched yet; validate only that the exact
# host-compiled GTK panel ELF links to guest GTK4 and the ISO's pinned
# gtk4-layer-shell SONAME. Never mistake this for a native screenshot.
gtk_panel=/mnt/melania-native/melania-panel
gtk_layer_lib=/mnt/melania-native/libgtk4-layer-shell.so.0
# A genuine freedesktop Melania-Fluent-Light theme MUST exist in this VM.
# Avoid silently accepting Adwaita when the real icon pack is missing.
gtk_icons=/mnt/melania-native/icons/Melania-Fluent-Light
[[ -f "$gtk_icons/index.theme" &&
   -f "$gtk_icons/apps/scalable/melania.svg" &&
   -f "$gtk_icons/apps/scalable/org.melaniadesktop.Files.svg" &&
   -f "$gtk_icons/apps/scalable/org.melaniadesktop.Settings.svg" &&
   -f "$gtk_icons/status/24x24/network-wireless-signal-excellent-symbolic.svg" ]] ||
  fatal 'isolated_real_Melania_Fluent_icon_theme_missing'
report 'MELANIA_QEMU_REAL_FLUENT_THEME_BUNDLED=true'
[[ -x "$gtk_panel" && -s "$gtk_layer_lib" ]] ||
  fatal 'real_GTK_panel_or_layer_shell_payload_missing'
gtk_link_log="$(mktemp -t melania-gtk-guest-link-XXXXXX)"
if ! LD_LIBRARY_PATH=/mnt/melania-native ldd "$gtk_panel" > "$gtk_link_log" 2>&1; then
  cat "$gtk_link_log"
  fatal 'real_GTK_panel_ELF_loader_failed_in_guest'
fi
cat "$gtk_link_log"
if grep -q 'not found' "$gtk_link_log" ||
   ! grep -q 'libgtk-4.so.1 => ' "$gtk_link_log" ||
   ! grep -q 'libgtk4-layer-shell.so.0 => /mnt/melania-native/' "$gtk_link_log"; then
  rm -f "$gtk_link_log"
  fatal 'real_GTK_panel_dependency_missing_in_guest'
fi
rm -f "$gtk_link_log"
report 'MELANIA_QEMU_GTK_PANEL_ELF_LINK_PASS=true'
mkdir -p /run/melania-native-qemu
chmod 0700 /run/melania-native-qemu

# libseat's seatd backend owns the DRM descriptor. It must run as a daemon
# inside this disposable VM; never open any device on the GitHub runner.
systemctl start seatd || fatal 'seatd_not_available'
[[ -S /run/seatd.sock ]] || fatal 'seatd_socket_unavailable'
report 'MELANIA_QEMU_NATIVE_SEATD_READY=true'

export LIBSEAT_BACKEND=seatd
export XDG_RUNTIME_DIR=/run/melania-native-qemu
export MELANIA_EXPERIMENTAL_SEAT=1
export MELANIA_KMS_TEST_ONLY=YES_QEMU_VM
unset DISPLAY WAYLAND_DISPLAY

# These tests deliberately enter with fd 0 from a real dedicated Linux VT,
# not the cloud-init serial console, a PTY, or SSH. The user-visible log is
# redirected to /dev/ttyS0 by cloud-init, preserving fd0=/dev/tty1.
timeout --signal=TERM --kill-after=3s 25s \
  "$binary" --capabilities < /dev/tty1 ||
  fatal 'native_capabilities_failed'
report 'MELANIA_QEMU_NATIVE_CAPABILITIES=true'

# Exercise the real libseat/udev/libinput event sources on the VM TTY.
# This stage enumerates device classes, but cannot inject any event into
# Wayland clients. It must exit cleanly before the KMS experiment starts.
input_log="$(mktemp -t melania-qemu-libinput-XXXXXX)"
if ! timeout --signal=TERM --kill-after=3s 18s \
  "$binary" --experimental-seat < /dev/tty1 | tee "$input_log"; then
  rm -f "$input_log"
  fatal 'native_libinput_session_smoke_failed'
fi
if ! grep -Eq '^MELANIA_NATIVE_INPUT_ENUMERATED keyboards=[1-9][0-9]* pointers=[1-9][0-9]* touch=[0-9]+ forwarded=false' "$input_log"; then
  rm -f "$input_log"
  fatal 'virtual_USB_keyboard_or_pointer_not_enumerated'
fi
rm -f "$input_log"
report 'MELANIA_QEMU_NATIVE_LIBINPUT_SESSION_PASS=true'

# Exercise real libseat/seatd DRM FD acquisition, close, and reopen in the
# disposable VM. Every new descriptor must initialize an independent real
# GBM/EGL/GLES context for EACH actual active CRTC mode, allocate and
# synchronize TWO DMA-BUF GPU frames per output and verify the kernel DRM
# topology unchanged. No VT switch is faked; no scanout is modified.
readonly_reopen_log="$(mktemp -t melania-qemu-readonly-reopen-XXXXXX)"
if ! MELANIA_NATIVE_READONLY_CYCLE=YES_QEMU_VM timeout --signal=TERM --kill-after=3s 40s \
  "$binary" --experimental-vt-reacquire < /dev/tty1 | tee "$readonly_reopen_log"; then
  cat "$readonly_reopen_log"
  rm -f "$readonly_reopen_log"
  fatal 'native_real_libseat_DRM_reopen_failed'
fi
if ! grep -Eq '^MELANIA_NATIVE_VT_READONLY_DRM_OPEN=1 crtcs=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_READONLY_DRM_OPEN=2 crtcs=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -q '^MELANIA_NATIVE_VT_READONLY_QEMU_CYCLE=true$' "$readonly_reopen_log" ||
   ! grep -q '^MELANIA_NATIVE_VT_READONLY_ACQUISITIONS=2$' "$readonly_reopen_log" ||
   ! grep -q '^MELANIA_NATIVE_VT_READONLY_ACTUAL_PAUSE_OBSERVED=false$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_DRM_FD_NODE_VERIFIED=1 rdev=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_DRM_FD_NODE_VERIFIED=2 rdev=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -q '^MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=1 frames=2$' "$readonly_reopen_log" ||
   ! grep -q '^MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=2 frames=2$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_DUPLICATED_DMABUF_IMPORT_VERIFIED=1 count=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_DUPLICATED_DMABUF_IMPORT_VERIFIED=2 count=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_REAL_OUTPUTS_REBUILT=1 count=[1-9][0-9]*$' "$readonly_reopen_log" ||
   ! grep -Eq '^MELANIA_NATIVE_VT_REAL_OUTPUTS_REBUILT=2 count=[1-9][0-9]*$' "$readonly_reopen_log" ||
   [[ "$(grep -Ec '^MELANIA_NATIVE_VT_REAL_OUTPUT_GBM crtc=.+ [0-9]+x[0-9]+ frames=2$' "$readonly_reopen_log")" -lt 2 ]]; then
  cat "$readonly_reopen_log"
  rm -f "$readonly_reopen_log"
  fatal 'native_libseat_DRM_reopen_evidence_missing'
fi
# Both independent seatd acquisitions MUST correspond to the same real
# kernel character-device number. The Rust backend additionally checks
# the inode and filesystem device on every opened libseat FD.
if [[ "$(grep -Ec '^MELANIA_NATIVE_VT_DRM_FD_NODE_VERIFIED=[12] rdev=[1-9][0-9]*$' "$readonly_reopen_log")" != 2 ]] ||
   [[ "$(grep -E '^MELANIA_NATIVE_VT_DRM_FD_NODE_VERIFIED=[12] rdev=[1-9][0-9]*$' "$readonly_reopen_log" | awk '{print $2}' | sort -u | wc -l)" != 1 ]]; then
  cat "$readonly_reopen_log"
  rm -f "$readonly_reopen_log"
  fatal 'libseat_DRM_node_identity_changed_across_reopen'
fi
rm -f "$readonly_reopen_log"
report 'MELANIA_QEMU_REAL_LIBSEAT_DRM_NODE_IDENTITY_PASS=true'
report 'MELANIA_QEMU_REAL_LIBSEAT_DRM_REOPEN_PASS=true'

# Separate genuine kernel VT transition through the same active seatd.
# This is still read-only DRM validation: neither probe presents a desktop.
vt_live_log="$(mktemp -t melania-qemu-native-vt-live-XXXXXX)"
if ! timeout --signal=TERM --kill-after=3s 45s python3 \
  /mnt/melania-native/melania-vt-guest.py --native-reacquire "$binary" |
  tee "$vt_live_log"; then
  rm -f "$vt_live_log"
  fatal 'native_live_VT_roundtrip_failed'
fi
awk '
  /^MELANIA_QEMU_NATIVE_VT_SWITCHED_AWAY=true$/ {if (!away) away=NR}
  /^MELANIA_QEMU_NATIVE_VT_SWITCHED_BACK=true$/ {if (!back) back=NR}
  /^MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=1 frames=2$/ {if (!one) one=NR}
  /^MELANIA_NATIVE_VT_READONLY_PAUSED=true$/ {if (!pause) pause=NR}
  /^MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=2 frames=2$/ {if (!two) two=NR}
  /^MELANIA_NATIVE_VT_DUPLICATED_DMABUF_IMPORT_VERIFIED=2 count=[1-9][0-9]*$/ {if (!imported) imported=NR}
  /^MELANIA_NATIVE_VT_READONLY_ACQUISITIONS=2$/ {if (!acquired) acquired=NR}
  /^MELANIA_NATIVE_VT_READONLY_ACTUAL_PAUSE_OBSERVED=true$/ {if (!observed) observed=NR}
  /^MELANIA_QEMU_NATIVE_VT_GBM_ROUNDTRIP_PASS=true$/ {if (!pass) pass=NR}
  /^MELANIA_NATIVE_PHYSICAL_VT_RESUME_GBM_VERIFIED=true$/ {bad=1}
  END {exit !(away && away<back && one && one<pause && pause<two &&
              two<imported && imported<acquired && acquired<observed && observed<pass && back<pass && !bad)}
' "$vt_live_log" || fatal 'native_live_VT_roundtrip_evidence_missing'
rm -f "$vt_live_log"

# Try the genuine Rust/Smithay KMS preflight, not a C substitute or mock.
# It is TEST_ONLY and never issues an atomic commit/page flip/scanout.
kms_test_log="$(mktemp -t melania-kms-preflight-XXXXXX)"
set +e
timeout --signal=TERM --kill-after=4s 70s \
  "$binary" --experimental-kms-test < /dev/tty1 | tee "$kms_test_log"
code=$?
set -e
report "MELANIA_QEMU_NATIVE_KMS_EXIT=$code"
[[ "$code" -eq 0 ]] || fatal 'native_KMS_TEST_ONLY_failed'
grep -qx 'MELANIA_NATIVE_KMS_TEST_LIBSEAT_DRM_CLOSED=true' "$kms_test_log" ||
  fatal 'native_KMS_TEST_ONLY_retained_seatd_DRM_device'
# Older drivers may not implement timeline/eventfd. Record the actual
# kernel result without turning unsupported into explicit-sync evidence.
explicit_sync_supported=false
if grep -qx 'MELANIA_NATIVE_DRM_SYNCOBJ_PROBE=timeline_and_eventfd_verified' "$kms_test_log"; then
  explicit_sync_supported=true
  grep -qx 'MELANIA_NATIVE_DRM_ACQUIRE_BLOCKER_VERIFIED=true' "$kms_test_log" ||
    fatal 'syncobj_kernel_acquire_blocker_missing'
  report 'MELANIA_QEMU_REAL_DRM_SYNCOBJ_TIMELINE_EVENTFD_PASS=true'
elif grep -qx 'MELANIA_NATIVE_DRM_SYNCOBJ_PROBE=timeline_only' "$kms_test_log"; then
  report 'MELANIA_QEMU_DRM_SYNCOBJ_EVENTFD_UNSUPPORTED=true'
elif grep -qx 'MELANIA_NATIVE_DRM_SYNCOBJ_PROBE=unsupported' "$kms_test_log"; then
  report 'MELANIA_QEMU_DRM_SYNCOBJ_TIMELINE_UNSUPPORTED=true'
else
  fatal 'native_DRM_syncobj_capability_probe_missing'
fi
rm -f "$kms_test_log"
report 'MELANIA_QEMU_NATIVE_KMS_PASS=true'

# Probe two REAL monitor-sized GBM DMA-BUF/GLES frames, rendered against the
# libseat-owned guest VirtIO GPU. This does NOT change the KMS scanout.
gpu_output_log="$(mktemp -t melania-gbm-output-XXXXXX)"
if ! timeout --signal=TERM --kill-after=3s 45s \
  "$binary" --experimental-gbm-output < /dev/tty1 | tee "$gpu_output_log"; then
  cat "$gpu_output_log"
  fatal 'native_output_sized_GBM_GLES_rendering_failed'
fi
if ! grep -Eq '^MELANIA_NATIVE_GBM_OUTPUT_SIZED_SYNCHRONIZED=[0-9]+x[0-9]+x2$' "$gpu_output_log"; then
  cat "$gpu_output_log"
  fatal 'native_output_sized_GBM_two_frames_not_verified'
fi
grep -qx 'MELANIA_NATIVE_GBM_OUTPUT_EPOCH_REVALIDATED=true' "$gpu_output_log" ||
  fatal 'native_output_sized_GBM_scanout_epoch_not_revalidated'
grep -Eq '^MELANIA_NATIVE_GBM_ALL_ACTIVE_OUTPUTS_SYNCHRONIZED=[1-8]$' "$gpu_output_log" ||
  fatal 'native_output_sized_GBM_complete_route_set_not_verified'
grep -qx 'MELANIA_NATIVE_STAGE2_LIBSEAT_DRM_CLOSED=true' "$gpu_output_log" ||
  fatal 'native_output_sized_GBM_did_not_retire_libseat_device'
rm -f "$gpu_output_log"
report 'MELANIA_QEMU_NATIVE_GBM_OUTPUT_SIZED_PASS=true'

# Real GPU-to-DRM bridge, ONLY inside this disposable QEMU VM. Unlike the
# preceding renderer-only probe this imports two GLES-rendered DMA-BUFs
# as DRM framebuffer IDs, verifies both KMS scanouts and restores the
# original Linux console CRTC/connector before libseat releases the card.
gpu_kms_log="$(mktemp -t melania-gbm-kms-XXXXXX)"
if ! MELANIA_NATIVE_VM_GBM_KMS=YES_DISPOSABLE_QEMU \
  timeout --signal=TERM --kill-after=3s 55s \
  "$binary" --experimental-gbm-kms-scanout < /dev/tty1 \
  > "$gpu_kms_log" 2>&1; then
  cat "$gpu_kms_log"
  fatal 'native_GLES_DMA_BUF_to_KMS_scanout_failed'
fi
cat "$gpu_kms_log"
for marker in \
  'MELANIA_NATIVE_GBM_KMS_GPU_FRAME_VISIBLE=1' \
  'MELANIA_NATIVE_GBM_KMS_GPU_FRAME_VISIBLE=2' \
  'MELANIA_NATIVE_GBM_KMS_ORIGINAL_ENCODER_FRAME_ACK=1' \
  'MELANIA_NATIVE_GBM_KMS_ORIGINAL_ENCODER_FRAME_ACK=2' \
  'MELANIA_NATIVE_GBM_KMS_VBLANK_EVENT_ACK=2' \
  'MELANIA_NATIVE_GBM_KMS_TOPOLOGY_STABLE_OUTPUTS=1' \
  'MELANIA_NATIVE_GBM_KMS_FLIP_LEDGER_CONFIRMED=1' \
  'MELANIA_NATIVE_GBM_KMS_ROLLBACK_ORIGINAL_ENCODER_VERIFIED=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_TWO_GPU_FRAMES_PASS=true' \
  'MELANIA_NATIVE_GBM_KMS_LIBSEAT_RELEASED=true' \
   'MELANIA_NATIVE_GBM_KMS_DRM_FD_IDENTITY_VERIFIED=true'; do
  grep -q "^${marker}$" "$gpu_kms_log" ||
    fatal "native_GLES_KMS_missing_${marker}"
done
rm -f "$gpu_kms_log"
report 'MELANIA_QEMU_NATIVE_GBM_KMS_TWO_REAL_FRAMES_PASS=true'

# Stage108: prove that the same GPU/GBM KMS path reuses exactly two
# output-sized DMA-BUFs for 24 real GLES renders and kernel page flips.
# Every flip must be acknowledged by the kernel and validated on the CRTC
# before its buffer is available for the next frame. This is NOT a login.
gpu_stress_log="$(mktemp -t melania-gbm-stress-XXXXXX)"
if ! MELANIA_NATIVE_VM_GBM_KMS=YES_DISPOSABLE_QEMU \
     MELANIA_NATIVE_VM_GBM_STRESS=YES_DISPOSABLE_QEMU \
    timeout --signal=TERM --kill-after=3s 90s \
    "$binary" --experimental-gbm-kms-scanout < /dev/tty1 \
    > "$gpu_stress_log" 2>&1; then
  cat "$gpu_stress_log"
  fatal 'native_24_GLES_DMA_BUF_KMS_scanouts_failed'
fi
for index in $(seq 1 24); do
  grep -q "^MELANIA_NATIVE_GBM_KMS_GPU_FRAME_VISIBLE=$index$" "$gpu_stress_log" ||
    fatal "GPU_stress_real_CRTC_frame_${index}_missing"
  grep -q "^MELANIA_NATIVE_GBM_KMS_ORIGINAL_ENCODER_FRAME_ACK=$index$" "$gpu_stress_log" ||
    fatal "GPU_stress_original_encoder_frame_${index}_unverified"
done
for marker in \
  'MELANIA_NATIVE_GBM_KMS_TOPOLOGY_STABLE_OUTPUTS=1' \
  'MELANIA_NATIVE_GBM_KMS_VBLANK_EVENT_ACK=24' \
  'MELANIA_NATIVE_GBM_KMS_FLIP_LEDGER_CONFIRMED=23' \
  'MELANIA_NATIVE_GBM_KMS_REUSED_DMA_BUFS=2' \
  'MELANIA_NATIVE_GBM_KMS_24_GPU_FRAMES_PASS=true' \
  'MELANIA_NATIVE_GBM_KMS_ROLLBACK_ORIGINAL_ENCODER_VERIFIED=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_LIBSEAT_RELEASED=true' \
   'MELANIA_NATIVE_GBM_KMS_DRM_FD_IDENTITY_VERIFIED=true'; do
  grep -q "^$marker$" "$gpu_stress_log" || {
    cat "$gpu_stress_log"
    fatal "GPU_stress_missing_${marker}"
  }
done
rm -f "$gpu_stress_log"
report 'MELANIA_QEMU_NATIVE_GBM_KMS_24_GPU_FRAMES_PASS=true'

# Dedicated lock-preparation probe: prove that both actual GBM buffers
# lose all previous fixture pixels before their real KMS presentation.
# This does NOT lock a user session, deliver input or authenticate anyone.
lock_blackout_log="$(mktemp -t melania-lock-blackout-XXXXXX)"
if ! MELANIA_NATIVE_VM_GBM_KMS=YES_DISPOSABLE_QEMU \
     MELANIA_NATIVE_VM_GBM_LOCK_BLACKOUT=YES_DISPOSABLE_QEMU \
     timeout --signal=TERM --kill-after=3s 60s \
     "$binary" --experimental-gbm-kms-scanout < /dev/tty1 \
     > "$lock_blackout_log" 2>&1; then
  cat "$lock_blackout_log"
  fatal 'native_lock_blackout_probe_failed'
fi
cat "$lock_blackout_log"
for marker in \
  'MELANIA_NATIVE_LOCK_PROOF_GPU_PIXELS=1 buffer=0 black=false' \
  'MELANIA_NATIVE_LOCK_PROOF_GPU_PIXELS=2 buffer=1 black=false' \
  'MELANIA_NATIVE_LOCK_PROOF_GPU_PIXELS=3 buffer=0 black=true' \
  'MELANIA_NATIVE_LOCK_PROOF_GPU_PIXELS=4 buffer=1 black=true' \
  'MELANIA_NATIVE_LOCK_PROOF_BLACK_SCANOUT_ACK=3 buffer=0' \
  'MELANIA_NATIVE_LOCK_PROOF_BLACK_SCANOUT_ACK=4 buffer=1' \
  'MELANIA_NATIVE_GBM_KMS_VBLANK_EVENT_ACK=4' \
  'MELANIA_NATIVE_GBM_KMS_FLIP_LEDGER_CONFIRMED=3' \
  'MELANIA_NATIVE_GBM_KMS_TOPOLOGY_STABLE_OUTPUTS=1' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_LOCK_BLACKOUT_PROBE_PASS=true' \
  'MELANIA_NATIVE_GBM_KMS_LIBSEAT_RELEASED=true' \
  'MELANIA_NATIVE_GBM_KMS_DRM_FD_IDENTITY_VERIFIED=true'; do
  grep -Fxq "$marker" "$lock_blackout_log" ||
    fatal "native_lock_blackout_missing_${marker}"
done
rm -f "$lock_blackout_log"
report 'MELANIA_QEMU_NATIVE_LOCK_BLACKOUT_PASS=true'


# Verify live old framebuffer metadata and acquired GEM handle lifecycle.
# This audit opens DRM only INSIDE the disposable QEMU guest and calls
# drmModeGetFB2 then GEM_CLOSE for each distinct returned GEM handle.
# No plane/mode/atomic setter is issued. It is not a rollback implementation.
fb2_probe=/mnt/melania-native/melania-fb2-probe
[[ -f "$fb2_probe" && -x "$fb2_probe" ]] ||
  fatal 'GEM_lease_probe_missing_from_payload'
MELANIA_FB2_QEMU_ONLY=YES_DISPOSABLE_VM \
  timeout --signal=TERM --kill-after=3s 20s "$fb2_probe" < /dev/tty1 ||
  fatal 'framebuffer_GEM_lifecycle_unverified'
report 'MELANIA_QEMU_NATIVE_FB2_GEM_CLOSE_PASS=true'

# Stage 23: a single visible framebuffer in a DISPOSABLE VM, separate from
# melania-native's still-disabled compositor scanout. This probe captures
# the old CRTC FB+mode, sets a synthetic VM-only framebuffer, and MUST restore
# the exact original CRTC before exiting. The QMP host watcher captures
# real virtual display pixels while the new framebuffer is active.
visible_probe=/mnt/melania-native/melania-visible-probe
[[ -f "$visible_probe" && -x "$visible_probe" ]] ||
  fatal 'QEMU_only_visible_probe_missing_from_payload'
MELANIA_QEMU_VISIBLE_FRAME=YES_DISPOSABLE_QEMU \
  timeout --signal=TERM --kill-after=3s 22s "$visible_probe" < /dev/tty1 ||
  fatal 'QEMU_visible_frame_or_CRTC_restore_failed'
report 'MELANIA_QEMU_NATIVE_VISIBLE_EXPERIMENT_PASS=true'

# Only AFTER the native process returns, confirm the console can still be
# changed and restored via Linux VT ioctl in the SAME disposable guest.
# This is a real VT test but NOT a rollback after visible scanout.
vt_probe=/mnt/melania-native/melania-vt-guest.py
[[ -f "$vt_probe" ]] || fatal 'vt_recovery_probe_missing_from_payload'
timeout --signal=TERM --kill-after=3s 25s python3 "$vt_probe" ||
  fatal 'post_KMS_linux_VT_recovery_failed'
report 'MELANIA_QEMU_NATIVE_POST_KMS_VT_PASS=true'
# Stage24: real Rust Smithay wl_compositor/wl_seat on the dedicated VM VT.
# This is a headless protocol/input bridge: no client framebuffer is scanned
# out and it MUST NOT install a login session on the guest or host.
client_probe=/mnt/melania-native/melania-wayland-client
[[ -f "$client_probe" && -x "$client_probe" ]] ||
  fatal 'real_libwayland_client_probe_missing'
bridge_log="$(mktemp -t melania-wayland-bridge-XXXXXX)"
MELANIA_NATIVE_LOCK_INPUT_PROBE=YES_QEMU_VM \
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 32s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$bridge_log" 2>&1 &
bridge_pid=$!
bridge_socket=''
for attempt in $(seq 1 100); do
  bridge_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$bridge_log" | head -n 1)"
  [[ -n "$bridge_socket" ]] && break
  kill -0 "$bridge_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$bridge_socket" ]]; then
  cat "$bridge_log"
  kill "$bridge_pid" 2>/dev/null || true
  wait "$bridge_pid" 2>/dev/null || true
  fatal 'native_Wayland_bridge_socket_unavailable'
fi
report 'MELANIA_QEMU_NATIVE_WAYLAND_BRIDGE_STARTED=true'
if ! MELANIA_NATIVE_LOCK_INPUT_PROBE=YES_QEMU_VM WAYLAND_DISPLAY="$bridge_socket" \
  timeout --signal=TERM --kill-after=3s 19s "$client_probe"; then
  cat "$bridge_log"
  kill "$bridge_pid" 2>/dev/null || true
  wait "$bridge_pid" 2>/dev/null || true
  fatal 'real_Wayland_keyboard_pointer_delivery_failed'
fi
if ! wait "$bridge_pid"; then
  cat "$bridge_log"
  fatal 'native_Wayland_bridge_failed'
fi
cat "$bridge_log"
grep -q '^MELANIA_NATIVE_WAYLAND_INPUT_FORWARDED=true' "$bridge_log" ||
  fatal 'libinput_events_not_forwarded_to_Smithay'
grep -q '^MELANIA_NATIVE_LOCK_INPUT_GATE_PASS=true$' "$bridge_log" ||
  fatal 'native_lock_input_gate_not_confirmed'
grep -q '^MELANIA_NATIVE_LOCK_INPUT_BLOCKED_KEYS=2$' "$bridge_log" ||
  fatal 'native_lock_input_key_pair_not_observed'
grep -q '^MELANIA_NATIVE_LOCK_INPUT_BLOCKED_BUTTONS=2$' "$bridge_log" ||
  fatal 'native_lock_input_button_pair_not_observed'
rm -f "$bridge_log"
report 'MELANIA_QEMU_NATIVE_LOCK_INPUT_ISOLATION_PASS=true'
report 'MELANIA_QEMU_NATIVE_WAYLAND_INPUT_PASS=true'
report 'MELANIA_QEMU_NATIVE_WAYLAND_RENDER_READY=false'

# Real ext-session-lock-v1 configure/ack/SHM handshake. No locked event
# is allowed in this headless probe: the real live KMS path is absent.
lock_client=/mnt/melania-native/melania-lock-wire-client
[[ -x "$lock_client" ]] || fatal 'lock_wire_client_missing'
lock_target=/run/melania-native-qemu/lock-wire-socket-name
rm -f "$lock_target" "$lock_target.pending"
lock_server_log="$(mktemp -t melania-lock-server-XXXXXX)"
lock_client_log="$(mktemp -t melania-lock-client-XXXXXX)"
MELANIA_QEMU_LOCK_WIRE=YES_QEMU_VM "$lock_client" locker "$lock_target" > "$lock_client_log" 2>&1 &
lock_client_pid=$!
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_LOCK_WIRE_PROBE=YES_QEMU_VM \
MELANIA_NATIVE_TRUSTED_LOCK_PID="$lock_client_pid" \
  timeout --signal=TERM --kill-after=3s 32s "$binary" --experimental-wayland-seat < /dev/tty1 > "$lock_server_log" 2>&1 &
lock_server_pid=$!
lock_socket=''
for attempt in $(seq 1 100); do
  lock_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$lock_server_log" | head -n 1)"
  [[ -n "$lock_socket" ]] && break
  kill -0 "$lock_server_pid" 2>/dev/null || break
  sleep .05
done
if [[ -z "$lock_socket" ]]; then
  cat "$lock_server_log" "$lock_client_log"
  kill "$lock_client_pid" "$lock_server_pid" 2>/dev/null || true
  fatal 'lock_wire_socket_missing'
fi
# A different kernel PID must not see the manager at all.
if ! MELANIA_QEMU_LOCK_WIRE=YES_QEMU_VM WAYLAND_DISPLAY="$lock_socket" \
  timeout --signal=TERM --kill-after=2s 5s "$lock_client" intruder; then
  kill "$lock_client_pid" "$lock_server_pid" 2>/dev/null || true
  fatal 'lock_wire_untrusted_global_filter_failed'
fi
(umask 077; printf '%s\n' "$lock_socket" > "$lock_target.pending"; mv "$lock_target.pending" "$lock_target")
# The actual trusted process PID was captured before opening its socket.
# Bound the shell wait independently of the Rust client's wire roundtrips.
for attempt in $(seq 1 180); do
  kill -0 "$lock_client_pid" 2>/dev/null || break
  sleep .05
done
if kill -0 "$lock_client_pid" 2>/dev/null; then
  cat "$lock_client_log" "$lock_server_log"
  kill "$lock_client_pid" "$lock_server_pid" 2>/dev/null || true
  fatal 'lock_wire_client_timeout'
fi
if ! wait "$lock_client_pid" || ! wait "$lock_server_pid"; then
  cat "$lock_client_log" "$lock_server_log"
  fatal 'lock_wire_roundtrip_failed'
fi
cat "$lock_client_log" "$lock_server_log"
for marker in \
  'MELANIA_NATIVE_LOCK_WIRE_CLIENT_ACK=true' \
  'MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true'; do
  grep -Fxq "$marker" "$lock_client_log" || fatal "lock_wire_client_missing_${marker}"
done
for marker in \
  'MELANIA_NATIVE_LOCK_WIRE_PEER_TRUSTED=false' \
  'MELANIA_NATIVE_LOCK_WIRE_PEER_TRUSTED=true' \
  'MELANIA_NATIVE_LOCK_WIRE_REQUEST_PENDING=true' \
  'MELANIA_NATIVE_LOCK_WIRE_SURFACE_CONFIGURED=true' \
  'MELANIA_NATIVE_LOCK_WIRE_CONFIGURED_BUFFER=true' \
  'MELANIA_NATIVE_LOCK_WIRE_REFUSED_NO_SCANOUT=true'; do
  grep -Fxq "$marker" "$lock_server_log" || fatal "lock_wire_server_missing_${marker}"
done
rm -f "$lock_target" "$lock_client_log" "$lock_server_log"
report 'MELANIA_QEMU_NATIVE_LOCK_WIRE_PASS=true'


# Stage 25: same Rust Wayland server, but exercise actual xdg-shell window and
# wlr-layer-shell panel configure/ack with a second client in a second,
# disposable VM-only run. This is a PROTOCOL milestone, not a visible GTK UI.
shell_client=/mnt/melania-native/melania-shell-client
[[ -x "$shell_client" ]] || fatal 'real_xdg_layer_protocol_client_missing'
shell_log="$(mktemp -t melania-wayland-shell-XXXXXX)"
shell_client_log="$(mktemp -t melania-wayland-role-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_NATIVE_SHELL_PROBE=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 32s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$shell_log" 2>&1 &
shell_pid=$!
shell_socket=''
for attempt in $(seq 1 100); do
  shell_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$shell_log" | head -n 1)"
  [[ -n "$shell_socket" ]] && break
  kill -0 "$shell_pid" 2>/dev/null || break
  sleep .1
done
shell_control_socket="$(sed -n 's/^MELANIA_NATIVE_CONTROL_SOCKET_READY=//p' "$shell_log" | head -n 1)"
if [[ -z "$shell_socket" || -z "$shell_control_socket" || ! -S "$shell_control_socket" ]]; then
  cat "$shell_log"
  kill "$shell_pid" 2>/dev/null || true
  wait "$shell_pid" 2>/dev/null || true
  fatal 'native_xdg_layer_socket_unavailable'
fi
if ! MELANIA_CONTROL_SOCKET="$shell_control_socket" \
     MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM WAYLAND_DISPLAY="$shell_socket" \
  timeout --signal=TERM --kill-after=3s 19s "$shell_client" > "$shell_client_log" 2>&1; then
  cat "$shell_client_log" "$shell_log"
  kill "$shell_pid" 2>/dev/null || true
  wait "$shell_pid" 2>/dev/null || true
  fatal 'real_xdg_layer_configure_ack_failed'
fi
if ! wait "$shell_pid"; then
  cat "$shell_log"
  fatal 'native_wayland_shell_server_failed'
fi
cat "$shell_client_log" "$shell_log"
grep -q '^MELANIA_NATIVE_XDG_ROLE_ROUNDTRIP_PASS=true' "$shell_client_log" ||
  fatal 'real_xdg_maximize_fullscreen_client_ACK_missing'
grep -q '^MELANIA_NATIVE_XDG_MINIMIZE_REQUEST_SENT=true' "$shell_client_log" ||
  fatal 'real_xdg_minimize_request_missing'
grep -q '^MELANIA_NATIVE_MANAGED_XDG_MINIMIZED=true' "$shell_log" ||
  fatal 'real_xdg_minimize_not_delivered'
grep -q '^MELANIA_NATIVE_CONTROL_RESTORE_PASS=true' "$shell_client_log" ||
  fatal 'real_xdg_restore_IPC_failed'
grep -q '^MELANIA_NATIVE_CONTROL_ACTIVATED=1' "$shell_log" ||
  fatal 'real_xdg_restore_not_applied'
for role_event in \
  'MELANIA_NATIVE_MANAGED_XDG_MAXIMIZED=true' \
  'MELANIA_NATIVE_MANAGED_XDG_MAXIMIZED=false' \
  'MELANIA_NATIVE_MANAGED_XDG_FULLSCREEN=true' \
  'MELANIA_NATIVE_MANAGED_XDG_FULLSCREEN=false'; do
  grep -q "^$role_event$" "$shell_log" || fatal "real_xdg_role_server_event_missing:$role_event"
done
grep -q '^MELANIA_NATIVE_SHELL_PROTOCOLS_READY=true' "$shell_log" ||
  fatal 'native_xdg_layer_shell_server_not_configured'
grep -q '^MELANIA_NATIVE_SHELL_RENDERED=false' "$shell_log" ||
  fatal 'native_wayland_shell_claimed_graphical_rendering'
rm -f "$shell_log" "$shell_client_log"
report 'MELANIA_QEMU_NATIVE_PANEL_CONTROL_RESTORE_PASS=true'
report 'MELANIA_QEMU_NATIVE_XDG_ROLE_ROUNDTRIP_PASS=true'
report 'MELANIA_QEMU_NATIVE_SHELL_PROBE_PASS=true'

# Stage83F: REAL libwayland client requests all five GTK-compatible layer
# namespaces. This is a configure/ACK protocol probe, not a GTK screenshot.
gtk_role_client=/mnt/melania-native/melania-gtk-five-roles
[[ -x "$gtk_role_client" ]] || fatal 'gtk_five_role_protocol_client_missing'
gtk_server_log="$(mktemp -t melania-gtk-roles-server-XXXXXX)"
gtk_client_log="$(mktemp -t melania-gtk-roles-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_GTK_MULTISURFACE=YES_QEMU_VM \
MELANIA_NATIVE_SHELL_PROBE=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 22s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$gtk_server_log" 2>&1 &
gtk_server_pid=$!
gtk_socket=''
for attempt in $(seq 1 100); do
  gtk_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gtk_server_log" | head -n 1)"
  [[ -n "$gtk_socket" ]] && break
  kill -0 "$gtk_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gtk_socket" ]]; then
  cat "$gtk_server_log"
  kill "$gtk_server_pid" 2>/dev/null || true
  wait "$gtk_server_pid" 2>/dev/null || true
  fatal 'gtk_five_role_protocol_socket_missing'
fi
if ! MELANIA_QEMU_GTK_FIVE_ROLES=YES_QEMU_VM WAYLAND_DISPLAY="$gtk_socket" \
  timeout --signal=TERM --kill-after=3s 12s "$gtk_role_client" \
  > "$gtk_client_log" 2>&1; then
  cat "$gtk_client_log" "$gtk_server_log"
  kill "$gtk_server_pid" 2>/dev/null || true
  wait "$gtk_server_pid" 2>/dev/null || true
  fatal 'gtk_five_role_protocol_client_failed'
fi
if ! wait "$gtk_server_pid"; then
  cat "$gtk_server_log"
  fatal 'gtk_five_role_protocol_server_failed'
fi
cat "$gtk_client_log" "$gtk_server_log"
grep -Fqx 'MELANIA_QEMU_GTK_REQUIRED_GLOBALS_PASS=true' "$gtk_client_log" ||
  fatal 'gtk4_required_wayland_globals_missing'
grep -q '^MELANIA_QEMU_GTK_FIVE_ROLE_CONFIGURES_PASS=true' "$gtk_client_log" ||
  fatal 'gtk_five_role_client_ACKs_missing'
grep -q '^MELANIA_NATIVE_LAYER_SURFACE_COUNT=5$' "$gtk_server_log" ||
  fatal 'gtk_five_role_server_count_missing'
for spec in 'melania-panel size=1280x52' 'melania-start size=510x565' 'melania-quick size=350x430' 'melania-notifications size=380x440' 'melania-calendar size=330x315'; do
  grep -Fqx "MELANIA_QEMU_GTK_ROLE_CONFIGURE_ACK=$spec" "$gtk_client_log" ||
    fatal "gtk_client_missing:$spec"
  grep -Fqx "MELANIA_NATIVE_GTK_LAYER_CONFIGURED=$spec" "$gtk_server_log" ||
    fatal "gtk_server_missing:$spec"
done
rm -f "$gtk_client_log" "$gtk_server_log"
report 'MELANIA_QEMU_GTK_FIVE_REAL_LAYER_ROLE_ACK_PASS=true'

# Stage83G: launch the actual Rust/GTK4 melania-panel executable, not a
# fabricated Wayland client. The QEMU bridge checks for its genuine Top layer
# role; GtkApplication's own startup profile proves that widgets were built.
# This is intentionally NOT a GTK frame / QMP / input / login claim.
gtk_smoke_server_log="$(mktemp -t melania-real-gtk-server-XXXXXX)"
gtk_smoke_client_log="$(mktemp -t melania-real-gtk-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_GTK_MULTISURFACE=YES_QEMU_VM \
MELANIA_NATIVE_SHELL_PROBE=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_SMOKE=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 26s \
  "$binary" --experimental-wayland-seat < /dev/tty1 \
  > "$gtk_smoke_server_log" 2>&1 &
gtk_smoke_server_pid=$!
gtk_smoke_socket=''
for attempt in $(seq 1 100); do
  gtk_smoke_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gtk_smoke_server_log" | head -n 1)"
  [[ -n "$gtk_smoke_socket" ]] && break
  kill -0 "$gtk_smoke_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gtk_smoke_socket" ]]; then
  cat "$gtk_smoke_server_log"
  kill "$gtk_smoke_server_pid" 2>/dev/null || true
  wait "$gtk_smoke_server_pid" 2>/dev/null || true
  fatal 'real_gtk_panel_wayland_socket_missing'
fi
mkdir -p /run/melania-native-qemu/config
# The independent DRM verifier has 48s; the GTK4 input recipient has
# 52s and Smithay 55s. Keep comments OUTSIDE the backslash-continued
# environment assignment: a shell comment inside that command breaks the
# exported LD_LIBRARY_PATH and WAYLAND_DISPLAY for the actual GTK process.
# The full QEMU run must still verify real USB input and DRM presentation.
LD_LIBRARY_PATH=/mnt/melania-native \
MELANIA_BUNDLE_DATA_DIR=/mnt/melania-native \
MELANIA_QEMU_VERIFY_FLUENT_LOOKUP=YES_DISPOSABLE_QEMU \
GDK_BACKEND=wayland GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
GTK_A11Y=none XDG_CONFIG_HOME=/run/melania-native-qemu/config \
WAYLAND_DISPLAY="$gtk_smoke_socket" MELANIA_PROFILE_START=1 \
  timeout --signal=TERM --kill-after=3s 20s "$gtk_panel" \
  > "$gtk_smoke_client_log" 2>&1 &
gtk_smoke_client_pid=$!
if ! wait "$gtk_smoke_server_pid"; then
  cat "$gtk_smoke_client_log" "$gtk_smoke_server_log"
  kill "$gtk_smoke_client_pid" 2>/dev/null || true
  wait "$gtk_smoke_client_pid" 2>/dev/null || true
  fatal 'real_gtk_panel_native_wayland_server_failed'
fi
kill "$gtk_smoke_client_pid" 2>/dev/null || true
wait "$gtk_smoke_client_pid" 2>/dev/null || true
cat "$gtk_smoke_client_log" "$gtk_smoke_server_log"
grep -q '^MELANIA_PANEL_BOOT_MS ' "$gtk_smoke_client_log" ||
  fatal 'real_gtk_panel_widget_build_not_confirmed'
grep -Fqx 'MELANIA_PANEL_ICON_THEME_SELECTED=Melania-Fluent-Light' "$gtk_smoke_client_log" ||
  fatal 'real_gtk_smoke_used_Adwaita_instead_of_Melania_Fluent'
grep -Fqx 'MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=true' "$gtk_smoke_client_log" ||
  fatal 'real_gtk_smoke_Fluent_icons_not_resolved_by_GTK4'
grep -q '^MELANIA_NATIVE_GTK_LAYER_CONFIGURED=melania-panel size=1280x52' "$gtk_smoke_server_log" ||
  fatal 'real_gtk_panel_top_layer_not_configured'
grep -q '^MELANIA_NATIVE_REAL_GTK_PANEL_LAYER_CONFIGURED=true' "$gtk_smoke_server_log" ||
  fatal 'real_gtk_panel_native_layer_not_seen'
rm -f "$gtk_smoke_client_log" "$gtk_smoke_server_log"
report 'MELANIA_QEMU_REAL_GTK_PANEL_STARTUP_PASS=true'

# Stage84: a SEPARATE opt-in run takes wl_shm pixels from the ACTUAL GTK4
# melania-panel and sends the owned copy through Smithay -> Rust DRM/KMS.
# The host independently verifies a live QMP screendump of the guest CRTC.
# No mock Wayland client, synthetic panel pixels, or production login.
# Resolve and validate the actual guest DRM receiver BEFORE launching
# background clients. Previous KMS stages declare this name much later.
continuous_kms=/mnt/melania-native/melania-continuous-kms
[[ -x "$continuous_kms" ]] || fatal 'real_gtk_KMS_Rust_receiver_missing'
gtk_kms_server_log="$(mktemp -t melania-gtk-kms-server-XXXXXX)"
gtk_kms_client_log="$(mktemp -t melania-gtk-kms-client-XXXXXX)"
gtk_kms_drm_log="$(mktemp -t melania-gtk-kms-drm-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_LAYER_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_GTK_MULTISURFACE=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_PIXEL_KMS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 47s \
  "$binary" --experimental-wayland-seat < /dev/tty1 \
  > "$gtk_kms_server_log" 2>&1 &
gtk_kms_server_pid=$!
gtk_kms_socket=''
for attempt in $(seq 1 100); do
  gtk_kms_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gtk_kms_server_log" | head -n 1)"
  [[ -n "$gtk_kms_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$gtk_kms_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gtk_kms_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$gtk_kms_server_log"
  kill "$gtk_kms_server_pid" 2>/dev/null || true
  wait "$gtk_kms_server_pid" 2>/dev/null || true
  fatal 'real_gtk_KMS_server_or_stream_unavailable'
fi
# The serial watcher must receive the unique marker while the GTK frame
# is still on the virtual CRTC; after restore the pixels are no longer there.
tail -n +1 -f -s 0.05 "$gtk_kms_drm_log" > /dev/ttyS0 &
gtk_kms_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=1 \
MELANIA_QEMU_REAL_GTK_PANEL_KMS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 40s \
  "$continuous_kms" < /dev/tty1 > "$gtk_kms_drm_log" 2>&1 &
gtk_kms_drm_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$gtk_kms_drm_log" && break
  kill -0 "$gtk_kms_drm_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$gtk_kms_drm_log"; then
  cat "$gtk_kms_server_log" "$gtk_kms_drm_log"
  kill "$gtk_kms_server_pid" "$gtk_kms_drm_pid" 2>/dev/null || true
  fatal 'real_gtk_KMS_DRM_receiver_unavailable'
fi
LD_LIBRARY_PATH=/mnt/melania-native \
MELANIA_BUNDLE_DATA_DIR=/mnt/melania-native \
MELANIA_QEMU_VERIFY_FLUENT_LOOKUP=YES_DISPOSABLE_QEMU \
GDK_BACKEND=wayland GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
GTK_A11Y=none XDG_CONFIG_HOME=/run/melania-native-qemu/config \
WAYLAND_DISPLAY="$gtk_kms_socket" MELANIA_PROFILE_START=1 \
  timeout --signal=TERM --kill-after=3s 35s "$gtk_panel" \
  > "$gtk_kms_client_log" 2>&1 &
gtk_kms_client_pid=$!
if ! wait "$gtk_kms_drm_pid"; then
  cat "$gtk_kms_client_log" "$gtk_kms_server_log" "$gtk_kms_drm_log"
  kill "$gtk_kms_server_pid" "$gtk_kms_client_pid" 2>/dev/null || true
  fatal 'real_gtk_KMS_CRTC_did_not_present_genuine_buffer'
fi
if ! wait "$gtk_kms_server_pid"; then
  cat "$gtk_kms_client_log" "$gtk_kms_drm_log" "$gtk_kms_server_log"
  kill "$gtk_kms_client_pid" 2>/dev/null || true
  fatal 'real_gtk_KMS_Smithay_image_owner_or_ACK_failed'
fi
kill "$gtk_kms_client_pid" "$gtk_kms_tail_pid" 2>/dev/null || true
wait "$gtk_kms_client_pid" 2>/dev/null || true
wait "$gtk_kms_tail_pid" 2>/dev/null || true
cat "$gtk_kms_client_log" "$gtk_kms_drm_log" "$gtk_kms_server_log"
grep -q '^MELANIA_PANEL_BOOT_MS ' "$gtk_kms_client_log" ||
  fatal 'real_gtk_KMS_app_did_not_build_widgets'
grep -Fqx 'MELANIA_PANEL_ICON_THEME_SELECTED=Melania-Fluent-Light' "$gtk_kms_client_log" ||
  fatal 'real_gtk_KMS_used_Adwaita_instead_of_Melania_Fluent'
grep -Fqx 'MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=true' "$gtk_kms_client_log" ||
  fatal 'real_gtk_KMS_Fluent_icons_not_resolved_by_GTK4'
# The real GTK4 client negotiates a 52px layer configure but its existing
# theme's natural widget minimum is 60px. Verify the ACTUAL owned buffer
# rather than silently treating configured geometry as a screenshot.
grep -q '^MELANIA_NATIVE_LAYER_OWNED_SHM_QUEUED=1280x60 layer=Top' "$gtk_kms_server_log" ||
  fatal 'real_gtk_KMS_client_buffer_not_imported_or_wrong_geometry'
grep -Fqx 'MELANIA_NATIVE_REAL_GTK_PANEL_KMS_ACK=1' "$gtk_kms_server_log" ||
  fatal 'real_gtk_KMS_native_scene_ACK_missing'
grep -Fqx 'MELANIA_RUST_REAL_GTK_PANEL_FRAME_VISIBLE=1' "$gtk_kms_drm_log" ||
  fatal 'real_gtk_KMS_guest_CRTC_frame_not_visible'
grep -Fqx 'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$gtk_kms_drm_log" ||
  fatal 'real_gtk_KMS_original_guest_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$gtk_kms_drm_log" ||
  fatal 'real_gtk_panel_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=1$' "$gtk_kms_drm_log" ||
  fatal 'kernel_scanout_route_not_verified_gtk_kms_drm_log_1'
rm -f "$gtk_kms_client_log" "$gtk_kms_drm_log" "$gtk_kms_server_log"
report 'MELANIA_QEMU_REAL_GTK_PANEL_KMS_SCANOUT_PASS=true'

# Stage85: NEW independent session, two KMS presentations of the SAME real
# GTK4 melania-panel surface. The panel repaints itself via its real CSS at
# 4.5 seconds after first presentation; a separate QMP monitor captures both.
# No saved screenshot, synthetic wl_shm client, or permanent theme changes.
gtk2_server_log="$(mktemp -t melania-gtk2-server-XXXXXX)"
gtk2_client_log="$(mktemp -t melania-gtk2-client-XXXXXX)"
gtk2_drm_log="$(mktemp -t melania-gtk2-drm-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_LAYER_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_GTK_MULTISURFACE=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_PIXEL_KMS=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_TWO_FRAME=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_START_KMS=YES_QEMU_VM \
MELANIA_NATIVE_REAL_GTK_START_INPUT=YES_QEMU_VM \
MELANIA_NATIVE_GTK_START_FOCUS=YES_QEMU_VM \
MELANIA_CONTROL_SOCKET=/run/melania-native-qemu/gtk-panel-control.sock \
  timeout --signal=TERM --kill-after=3s 55s \
  "$binary" --experimental-wayland-seat < /dev/tty1 \
  > "$gtk2_server_log" 2>&1 &
gtk2_server_pid=$!
gtk2_socket=''
for attempt in $(seq 1 100); do
  gtk2_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gtk2_server_log" | head -n 1)"
  [[ -n "$gtk2_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$gtk2_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gtk2_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$gtk2_server_log"
  kill "$gtk2_server_pid" 2>/dev/null || true
  wait "$gtk2_server_pid" 2>/dev/null || true
  fatal 'real_GTK_two_frame_Smithay_or_stream_missing'
fi
# The live serial marker is needed while each actual CRTC framebuffer exists.
tail -n +1 -f -s 0.05 "$gtk2_drm_log" > /dev/ttyS0 &
gtk2_tail_pid=$!
# Stage87: capture the REAL libinput and GTK shell path as it happens.
# Delayed final log concatenation cannot diagnose lost USB keyboard events.
tail -n +1 -f -s 0.05 "$gtk2_server_log" > /dev/ttyS0 &
gtk2_server_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=3 \
MELANIA_QEMU_REAL_GTK_PANEL_KMS=YES_QEMU_VM \
MELANIA_QEMU_GTK_TWO_FRAME_KMS=YES_QEMU_VM \
MELANIA_QEMU_GTK_START_KMS=YES_QEMU_VM \
MELANIA_QEMU_GTK_SEARCH_INPUT=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 48s \
  "$continuous_kms" < /dev/tty1 > "$gtk2_drm_log" 2>&1 &
gtk2_drm_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$gtk2_drm_log" && break
  kill -0 "$gtk2_drm_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$gtk2_drm_log"; then
  cat "$gtk2_server_log" "$gtk2_drm_log"
  kill "$gtk2_server_pid" "$gtk2_drm_pid" 2>/dev/null || true
  fatal 'real_GTK_two_frame_DRM_receiver_unavailable'
fi
LD_LIBRARY_PATH=/mnt/melania-native \
MELANIA_BUNDLE_DATA_DIR=/mnt/melania-native \
MELANIA_QEMU_VERIFY_FLUENT_LOOKUP=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_GTK_SECOND_FRAME=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_GTK_START_FROM_SUPER=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_GTK_SEARCH_INPUT=YES_DISPOSABLE_QEMU \
MELANIA_CONTROL_SOCKET=/run/melania-native-qemu/gtk-panel-control.sock \
GDK_BACKEND=wayland GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
GTK_A11Y=none XDG_CONFIG_HOME=/run/melania-native-qemu/config \
WAYLAND_DISPLAY="$gtk2_socket" MELANIA_PROFILE_START=1 \
  timeout --signal=TERM --kill-after=3s 52s "$gtk_panel" \
  > "$gtk2_client_log" 2>&1 &
gtk2_client_pid=$!
if ! wait "$gtk2_drm_pid"; then
  cat "$gtk2_client_log" "$gtk2_server_log" "$gtk2_drm_log"
  kill "$gtk2_server_pid" "$gtk2_client_pid" 2>/dev/null || true
  fatal 'real_GTK_two_distinct_frames_not_presented_on_CRTC'
fi
if ! wait "$gtk2_server_pid"; then
  cat "$gtk2_client_log" "$gtk2_drm_log" "$gtk2_server_log"
  kill "$gtk2_client_pid" 2>/dev/null || true
  fatal 'real_GTK_two_frame_Smithay_ACK_or_owner_failed'
fi
kill "$gtk2_client_pid" "$gtk2_tail_pid" "$gtk2_server_tail_pid" 2>/dev/null || true
wait "$gtk2_client_pid" 2>/dev/null || true
wait "$gtk2_tail_pid" 2>/dev/null || true
cat "$gtk2_client_log" "$gtk2_drm_log" "$gtk2_server_log"
grep -Fqx 'MELANIA_QEMU_GTK_SECOND_REAL_FRAME_REQUESTED=true' "$gtk2_client_log" ||
  fatal 'real_GTK_second_frame_not_repainted_by_client'
grep -Fqx 'MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=true' "$gtk2_client_log" ||
  fatal 'real_GTK_two_frame_Fluent_lookup_missing'
grep -Fqx 'MELANIA_NATIVE_REAL_GTK_PANEL_KMS_ACK=3' "$gtk2_server_log" ||
  fatal 'real_GTK_two_frame_Smithay_owned_buffer_ACK_missing'
grep -Fqx 'MELANIA_NATIVE_REAL_GTK_TWO_FRAME_KMS_PASS=true' "$gtk2_server_log" ||
  fatal 'real_GTK_two_frame_Smithay_validation_failed'
grep -Fqx 'MELANIA_RUST_REAL_GTK_TWO_FRAME_KMS_PASS=true' "$gtk2_drm_log" ||
  fatal 'real_GTK_second_frame_CRTC_verification_failed'
grep -Fqx 'MELANIA_NATIVE_GTK_START_REAL_KEYBOARD_FOCUS=true' "$gtk2_server_log" ||
  fatal 'real_GTK_Start_wl_shm_not_keyboard_focused'
grep -Fqx 'MELANIA_QEMU_GTK_START_REAL_SEARCH_TYPED=true' "$gtk2_client_log" ||
  fatal 'real_GTK_Start_search_entry_not_typed_via_USB'
grep -Fqx 'MELANIA_NATIVE_GTK_SUPER_KEY_RELEASED=true' "$gtk2_server_log" ||
  fatal 'real_USB_Super_key_not_delivered_by_libinput'
grep -Fqx 'MELANIA_QEMU_GTK_START_SUPER_IPC_OPEN=true' "$gtk2_client_log" ||
  fatal 'real_GTK_Start_not_opened_by_private_Super_IPC'
grep -Fqx 'MELANIA_QEMU_GTK_START_OVERLAY_PRESENTED=true' "$gtk2_client_log" ||
  fatal 'real_GTK_Start_surface_not_presented_by_client'
grep -Fqx 'MELANIA_NATIVE_REAL_GTK_START_OVERLAY_KMS_PASS=true' "$gtk2_server_log" ||
  fatal 'real_GTK_Start_surface_not_owned_by_Smithay'
grep -Fqx 'MELANIA_RUST_REAL_GTK_START_OVERLAY_KMS_PASS=true' "$gtk2_drm_log" ||
  fatal 'real_GTK_Start_third_CRTC_FB_ID_not_verified'
grep -Fqx 'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$gtk2_drm_log" ||
  fatal 'real_GTK_two_frame_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$gtk2_drm_log" ||
  fatal 'real_gtk_two_frame_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=3$' "$gtk2_drm_log" ||
  fatal 'kernel_scanout_route_not_verified_gtk2_drm_log_3'
rm -f "$gtk2_client_log" "$gtk2_drm_log" "$gtk2_server_log"
report 'MELANIA_QEMU_REAL_GTK_TWO_FRAME_KMS_SCANOUT_PASS=true'
report 'MELANIA_QEMU_REAL_GTK_START_OVERLAY_KMS_SCANOUT_PASS=true'

# Stage 26: The Rust native Smithay server accepts an actual Wayland xdg
# client's wl_shm XRGB8888 buffer and composes the client's pixels into
# an immutable QEMU-only framebuffer snapshot. A separate short-lived
# C/libdrm diagnostic presents those EXACT pixels and restores the CRTC.
# This is not a live Rust KMS compositor or a GTK application session.
pixel_client=/mnt/melania-native/melania-pixel-client
pixel_scanout=/mnt/melania-native/melania-pixel-scanout
rust_kms=/mnt/melania-native/melania-rust-kms
[[ -x "$rust_kms" ]] || fatal 'QEMU_Rust_two_frame_KMS_binary_missing'
[[ -x "$pixel_client" && -x "$pixel_scanout" ]] ||
  fatal 'QEMU_real_client_window_probes_missing'
pixel_log="$(mktemp -t melania-pixel-bridge-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_UPDATES=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 32s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$pixel_log" 2>&1 &
pixel_pid=$!
pixel_socket=''
for attempt in $(seq 1 100); do
  pixel_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$pixel_log" | head -n 1)"
  [[ -n "$pixel_socket" ]] && break
  kill -0 "$pixel_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$pixel_socket" ]]; then
  cat "$pixel_log"
  kill "$pixel_pid" 2>/dev/null || true
  wait "$pixel_pid" 2>/dev/null || true
  fatal 'QEMU_real_client_socket_unavailable'
fi
if ! MELANIA_NATIVE_TWO_FRAMES=YES_QEMU_VM WAYLAND_DISPLAY="$pixel_socket" \
  timeout --signal=TERM --kill-after=3s 19s "$pixel_client"; then
  cat "$pixel_log"
  kill "$pixel_pid" 2>/dev/null || true
  wait "$pixel_pid" 2>/dev/null || true
  fatal 'QEMU_real_xdg_client_wl_shm_failed'
fi
report 'MELANIA_QEMU_NATIVE_WL_OUTPUT_PASS=true'
if ! wait "$pixel_pid"; then
  cat "$pixel_log"
  fatal 'Rust_compositor_did_not_capture_client_buffer'
fi
cat "$pixel_log"
grep -q '^MELANIA_NATIVE_WL_OUTPUT_ADVERTISED=1280x800' "$pixel_log" ||
  fatal 'native_output_not_advertised'
grep -q '^MELANIA_NATIVE_CLIENT_SHM_IMPORTED=true' "$pixel_log" ||
  fatal 'wl_shm_pixels_not_imported'
grep -q '^MELANIA_NATIVE_CLIENT_FRAME_SNAPSHOT_READY=true' "$pixel_log" ||
  fatal 'Rust_client_frame_composition_missing'
[[ -f /run/melania-native-qemu/client-frame.bgra ]] ||
  fatal 'Rust_composed_frame_missing'
[[ -f /run/melania-native-qemu/client-frame-2.bgra ]] ||
  fatal 'Rust_second_client_frame_missing'
grep -q '^MELANIA_NATIVE_CLIENT_FRAME_COUNT=2' "$pixel_log" ||
  fatal 'Rust_did_not_compose_two_distinct_client_commits'
rm -f "$pixel_log"
report 'MELANIA_QEMU_NATIVE_RUST_CLIENT_FRAME_COMPOSED=true'

# Stage28: Rust drm-rs directly scans out the TWO real client-owned buffers,
# including one page_flip, and verifies original CRTC restore. This runs
# independently from the earlier C/libdrm Stage26 regression probe.
MELANIA_QEMU_RUST_TWO_FRAME_KMS=YES_DISPOSABLE_QEMU \
  timeout --signal=TERM --kill-after=3s 27s "$rust_kms" < /dev/tty1 ||
  fatal 'QEMU_Rust_drm_two_frame_page_flip_or_restore_failed'
report 'MELANIA_QEMU_NATIVE_RUST_DIRECT_KMS_PASS=true'

MELANIA_QEMU_CLIENT_WINDOW_FRAME=YES_DISPOSABLE_QEMU \
  timeout --signal=TERM --kill-after=3s 22s "$pixel_scanout" < /dev/tty1 ||
  fatal 'QEMU_client_window_scanout_or_CRTC_restore_failed'
report 'MELANIA_QEMU_NATIVE_CLIENT_WINDOW_SCANOUT_PASS=true'
report 'MELANIA_NATIVE_LIVE_KMS_RENDERING=false'

# Stage 29: the Smithay server stays ALIVE while a separate Rust drm-rs
# process presents THREE real client commits. Each wl_shm release waits for
# the DRM process to acknowledge that frame; the third ack follows restore.
# This is a bounded integration test, not a continuous native desktop.
stream_binary=/mnt/melania-native/melania-rust-stream
[[ -x "$stream_binary" ]] || fatal 'Rust_live_stream_KMS_binary_missing'
stream_server_log="$(mktemp -t melania-live-smithay-XXXXXX)"
stream_kms_log="$(mktemp -t melania-live-kms-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 39s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$stream_server_log" 2>&1 &
stream_server_pid=$!
live_socket=''
for attempt in $(seq 1 100); do
  live_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$stream_server_log" | head -n 1)"
  [[ -n "$live_socket" ]] && grep -q '^MELANIA_NATIVE_FRAME_STREAM_SOCKET_READY=true' "$stream_server_log" && break
  kill -0 "$stream_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$live_socket" || ! -S /run/melania-native-qemu/frame-stream.sock ]]; then
  cat "$stream_server_log"
  kill "$stream_server_pid" 2>/dev/null || true
  wait "$stream_server_pid" 2>/dev/null || true
  fatal 'Smithay_guest_live_frame_stream_unavailable'
fi

MELANIA_QEMU_RUST_LIVE_STREAM_KMS=YES_DISPOSABLE_QEMU \
  timeout --signal=TERM --kill-after=3s 38s \
  "$stream_binary" < /dev/tty1 2>&1 | tee "$stream_kms_log" &
stream_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_STREAM_KMS_CONNECTED=true' "$stream_kms_log" && break
  kill -0 "$stream_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_STREAM_KMS_CONNECTED=true' "$stream_kms_log"; then
  cat "$stream_server_log"
  kill "$stream_server_pid" "$stream_kms_pid" 2>/dev/null || true
  wait "$stream_server_pid" "$stream_kms_pid" 2>/dev/null || true
  fatal 'Rust_KMS_did_not_connect_to_live_Smithay_stream'
fi
if ! MELANIA_NATIVE_THREE_FRAMES=YES_QEMU_VM \
  MELANIA_NATIVE_WAIT_PRESENT_CALLBACK=YES_QEMU_VM WAYLAND_DISPLAY="$live_socket" \
  timeout --signal=TERM --kill-after=3s 31s "$pixel_client"; then
  cat "$stream_server_log"
  kill "$stream_server_pid" "$stream_kms_pid" 2>/dev/null || true
  wait "$stream_server_pid" "$stream_kms_pid" 2>/dev/null || true
  fatal 'real_Wayland_client_three_live_commits_failed'
fi
if ! wait "$stream_kms_pid"; then
  cat "$stream_server_log"
  fatal 'Rust_live_stream_page_flips_or_CRTC_restore_failed'
fi
if ! wait "$stream_server_pid"; then
  cat "$stream_server_log"
  fatal 'Smithay_live_stream_session_failed'
fi
cat "$stream_server_log"
grep -q '^MELANIA_RUST_STREAM_THREE_CLIENT_FRAMES_PASS=true' "$stream_kms_log" ||
  fatal 'Rust_live_KMS_three_presentations_missing'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$stream_kms_log" ||
  fatal 'Rust_live_stream_original_CRTC_not_restored'
grep -q '^MELANIA_NATIVE_CLIENT_FRAME_COUNT=3' "$stream_server_log" ||
  fatal 'Smithay_did_not_deliver_three_real_client_buffers'
grep -q '^MELANIA_NATIVE_KMS_STREAM_THREE_FRAMES=true' "$stream_server_log" ||
  fatal 'Smithay_native_live_stream_not_acknowledged'
grep -q '^MELANIA_NATIVE_FRAME_CALLBACKS_PRESENTED_PASS=true' "$stream_server_log" ||
  fatal 'Smithay_did_not_deliver_three_post_KMS_frame_callbacks'
grep -q '^MELANIA_NATIVE_FRAME_CALLBACK_COUNT=3' "$stream_server_log" ||
  fatal 'Smithay_frame_callback_count_incorrect'
# Stage32: the three callbacks are also tied to scheduler tickets which
# must be retired only after the individual Rust KMS ACK arrives.
for index in 1 2 3; do
  grep -q "^MELANIA_NATIVE_SCHEDULED_FRAME_ACK=$index$" "$stream_server_log" ||
    fatal "Smithay_scheduled_frame_ticket_$index_not_retired"
done
report 'MELANIA_QEMU_NATIVE_SCHEDULED_FRAMES_PASS=true'
rm -f "$stream_server_log" "$stream_kms_log"
report 'MELANIA_QEMU_NATIVE_LIVE_WAYLAND_KMS_STREAM_PASS=true'
report 'MELANIA_QEMU_NATIVE_PRESENTED_FRAME_CALLBACKS_PASS=true'
report 'MELANIA_NATIVE_CONTINUOUS_COMPOSITOR_READY=false'

# Stage33: a separate, still disposable VM experiment uses TWO independent
# xdg_toplevel clients with genuine wl_shm pixel buffers. Exactly three
# commits are presented: A, B, A. The scene must retain window A when B
# commits, and retain window B when A changes. QMP checks BOTH regions.
rm -f /run/melania-native-qemu/frame-stream.sock
multi_server_log="$(mktemp -t melania-two-window-server-XXXXXX)"
multi_kms_log="$(mktemp -t melania-two-window-kms-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_ASYNC_KMS=YES_QEMU_VM \
MELANIA_NATIVE_DRAG_REDRAW=YES_QEMU_VM \
MELANIA_NATIVE_CLOSE_REDRAW=YES_QEMU_VM \
MELANIA_NATIVE_REOPEN_REDRAW=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 74s \
  "$binary" --experimental-wayland-seat < /dev/tty1 > "$multi_server_log" 2>&1 &
multi_server_pid=$!
# Expose the REAL compositor's markers on the QEMU serial console while
# it is running. A final cat after wait() is far too late for the tablet
# injector's second click. Follow only this guest-private temporary log.
tail -n +1 -f -s 0.2 "$multi_server_log" > /dev/ttyS0 &
multi_tail_pid=$!
multi_socket=''
for attempt in $(seq 1 100); do
  multi_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$multi_server_log" | head -n 1)"
  [[ -n "$multi_socket" ]] && grep -q '^MELANIA_NATIVE_FRAME_STREAM_SOCKET_READY=true' "$multi_server_log" && break
  kill -0 "$multi_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$multi_socket" || ! -S /run/melania-native-qemu/frame-stream.sock ]]; then
  cat "$multi_server_log"
  kill "$multi_server_pid" 2>/dev/null || true
  wait "$multi_server_pid" 2>/dev/null || true
  fatal 'two_window_live_wayland_socket_unavailable'
fi
MELANIA_QEMU_RUST_LIVE_STREAM_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_QEMU_DRAG_FRAME=YES_QEMU_VM \
MELANIA_QEMU_CLOSE_FRAME=YES_QEMU_VM \
MELANIA_QEMU_REOPEN_FRAME=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 73s \
  "$stream_binary" < /dev/tty1 2>&1 | tee "$multi_kms_log" &
multi_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_STREAM_KMS_CONNECTED=true' "$multi_kms_log" && break
  kill -0 "$multi_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_STREAM_KMS_CONNECTED=true' "$multi_kms_log"; then
  kill "$multi_server_pid" "$multi_kms_pid" 2>/dev/null || true
  wait "$multi_server_pid" "$multi_kms_pid" 2>/dev/null || true
  fatal 'two_window_Rust_KMS_not_connected'
fi
if ! MELANIA_NATIVE_THREE_FRAMES=YES_QEMU_VM \
  MELANIA_NATIVE_WAIT_PRESENT_CALLBACK=YES_QEMU_VM \
  MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
  MELANIA_NATIVE_CLOSE_REDRAW=YES_QEMU_VM \
  MELANIA_NATIVE_REOPEN_REDRAW=YES_QEMU_VM WAYLAND_DISPLAY="$multi_socket" \
  timeout --signal=TERM --kill-after=3s 53s "$pixel_client"; then
  cat "$multi_server_log"
  kill "$multi_server_pid" "$multi_kms_pid" 2>/dev/null || true
  wait "$multi_server_pid" "$multi_kms_pid" 2>/dev/null || true
  fatal 'two_window_Wayland_client_commit_failed'
fi
wait "$multi_kms_pid" || fatal 'two_window_KMS_three_presentations_failed'
wait "$multi_server_pid" || fatal 'two_window_Smithay_failed'
kill "$multi_tail_pid" 2>/dev/null || true
wait "$multi_tail_pid" 2>/dev/null || true
cat "$multi_server_log"
grep -q '^MELANIA_NATIVE_TWO_REAL_WINDOWS_COMPOSITED=true' "$multi_server_log" ||
  fatal 'two_windows_not_retained_in_scene'
grep -q '^MELANIA_NATIVE_ASYNC_KMS_WORKER_STARTED=true' "$multi_server_log" ||
  fatal 'async_KMS_worker_not_started'
for index in 1 2 3; do
  grep -q "^MELANIA_NATIVE_ASYNC_FRAME_SUBMITTED=$index$" "$multi_server_log" ||
    fatal "async_frame_$index_not_submitted"
  grep -q "^MELANIA_NATIVE_ASYNC_FRAME_COMPLETED=$index$" "$multi_server_log" ||
    fatal "async_frame_$index_not_completed"
done
grep -q '^MELANIA_NATIVE_FRAME_CALLBACK_COUNT=3' "$multi_server_log" ||
  fatal 'two_window_frame_callbacks_missing'
grep -q '^MELANIA_NATIVE_DRAG_FRAME_SUBMITTED=4' "$multi_server_log" ||
  fatal 'real_pointer_move_did_not_submit_KMS_redraw'
grep -q '^MELANIA_NATIVE_DRAG_FRAME_ACKED=4' "$multi_server_log" ||
  fatal 'drag_redraw_did_not_receive_KMS_ACK'
grep -q '^MELANIA_NATIVE_DRAG_FRAME_VISIBLE=true' "$multi_server_log" ||
  fatal 'drag_redraw_not_retained_through_scene'
grep -q '^MELANIA_RUST_COMPOSITOR_DRAG_FRAME4_PASS=true' "$multi_kms_log" ||
  fatal 'Rust_KMS_fourth_frame_not_presented'
grep -q '^MELANIA_NATIVE_CLIENT_FIRST_WINDOW_DESTROYED=true' "$multi_server_log" ||
  fatal 'real_Wayland_first_window_not_destroyed'
grep -q '^MELANIA_NATIVE_CLOSE_DAMAGE_QUEUED=true' "$multi_server_log" ||
  fatal 'first_window_close_did_not_invalidate_scene'
grep -q '^MELANIA_NATIVE_CLOSE_FRAME_SUBMITTED=5' "$multi_server_log" ||
  fatal 'fifth_close_scene_not_submitted'
grep -q '^MELANIA_NATIVE_CLOSE_FRAME_ACKED=5' "$multi_server_log" ||
  fatal 'fifth_close_scene_not_acknowledged'
grep -q '^MELANIA_NATIVE_CLOSE_FRAME_VISIBLE=true' "$multi_server_log" ||
  fatal 'fifth_close_scene_not_verified_by_Smithay'
grep -q '^MELANIA_RUST_CLOSE_FRAME5_PASS=true' "$multi_kms_log" ||
  fatal 'Rust_KMS_fifth_close_frame_not_presented'
grep -q '^MELANIA_NATIVE_CLIENT_REOPENED_XDG_COMMITTED=true' "$multi_server_log" ||
  fatal 'real_new_client_xdg_toplevel_not_committed'
grep -q '^MELANIA_NATIVE_REOPEN_WINDOW_SLOT=1' "$multi_server_log" ||
  fatal 'new_Wayland_client_did_not_reuse_freed_slot_one'
grep -q '^MELANIA_NATIVE_REOPEN_FRAME_SUBMITTED=6' "$multi_server_log" ||
  fatal 'sixth_reopen_frame_not_scheduled'
grep -q '^MELANIA_NATIVE_REOPEN_FRAME_ACKED=6' "$multi_server_log" ||
  fatal 'sixth_reopen_frame_not_acknowledged'
grep -q '^MELANIA_NATIVE_REOPEN_FRAME_CALLBACK_DONE=true' "$multi_server_log" ||
  fatal 'real_reopened_Wayland_client_callback_not_dispatched_after_KMS'
grep -q '^MELANIA_NATIVE_REOPEN_FRAME_VISIBLE=true' "$multi_server_log" ||
  fatal 'reopened_client_not_retained_through_KMS'
grep -q '^MELANIA_RUST_REOPEN_FRAME6_PASS=true' "$multi_kms_log" ||
  fatal 'Rust_KMS_sixth_reopen_frame_not_presented'
# Unlike a source-text-only check, these records are written by the
# generation planner after the genuine DRM/KMS ACK. Expect exactly six
# strictly increasing scene generations during the two-client VM exercise.
if ! awk -F= '/^MELANIA_NATIVE_SCENE_GENERATION_ACK=/ {
    generation=$2+0
    if (count>0 && generation<=previous) bad=1
    previous=generation
    count++
} END {if (count!=6 || bad) exit 1}' "$multi_server_log"; then
  fatal 'native_scene_generation_sequence_not_acknowledged_by_KMS'
fi
report 'MELANIA_QEMU_SCENE_GENERATIONS_ACKED=6'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$multi_kms_log" ||
  fatal 'two_window_KMS_original_CRTC_not_restored'
for index in 1 2 3; do
  grep -q "^MELANIA_NATIVE_SCHEDULED_FRAME_ACK=$index$" "$multi_server_log" ||
    fatal "two_window_frame_ticket_$index_not_retired"
done
rm -f "$multi_server_log" "$multi_kms_log"
report 'MELANIA_QEMU_TWO_REAL_WINDOWS_COMPOSITED_PASS=true'
report 'MELANIA_QEMU_NONBLOCKING_KMS_WORKER_PASS=true'
report 'MELANIA_QEMU_REAL_WINDOW_CLOSE_KMS_FRAME5_PASS=true'
report 'MELANIA_QEMU_REAL_WINDOW_REOPEN_KMS_FRAME6_PASS=true'
report 'MELANIA_NATIVE_CONTINUOUS_COMPOSITOR_READY=false'

# Stage46: a SEPARATE disposable QEMU test must prove more than six
# successive *real* Wayland wl_shm commits, KMS CRTC FB_ID acknowledgements
# and frame.done/buffer.release pairs. Legacy stages 1–6 remain unchanged.
continuous_server=/mnt/melania-native/melania-native
continuous_kms=/mnt/melania-native/melania-continuous-kms
continuous_client=/mnt/melania-native/melania-continuous-client
[[ -x "$continuous_kms" && -x "$continuous_client" ]] ||
  fatal 'continuous_VM_executables_missing'
continuous_server_log="$(mktemp -t melania-continuous-server-XXXXXX)"
continuous_kms_log="$(mktemp -t melania-continuous-kms-XXXXXX)"
continuous_client_log="$(mktemp -t melania-continuous-client-XXXXXX)"
# Emit frame-visible markers WHILE the DRM framebuffer is still active.
# QMP on the host observes the real pixels before the CRTC is restored.
tail -n +1 -f -s 0.05 "$continuous_kms_log" > /dev/ttyS0 &
continuous_tail_pid=$!
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 72s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$continuous_server_log" 2>&1 &
continuous_server_pid=$!
continuous_socket=''
for attempt in $(seq 1 100); do
  continuous_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$continuous_server_log" | head -n 1)"
  [[ -n "$continuous_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$continuous_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$continuous_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$continuous_server_log"
  fatal 'continuous_Wayland_bridge_never_listened'
fi
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
  timeout --signal=TERM --kill-after=3s 65s \
  "$continuous_kms" < /dev/tty1 > "$continuous_kms_log" 2>&1 &
continuous_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$continuous_kms_log" && break
  kill -0 "$continuous_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$continuous_kms_log"; then
  cat "$continuous_kms_log" "$continuous_server_log"
  kill "$continuous_server_pid" "$continuous_kms_pid" 2>/dev/null || true
  fatal 'continuous_Rust_KMS_not_connected'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$continuous_socket" \
  timeout --signal=TERM --kill-after=3s 62s \
  "$continuous_client" > "$continuous_client_log" 2>&1; then
  cat "$continuous_client_log" "$continuous_kms_log" "$continuous_server_log"
  kill "$continuous_server_pid" "$continuous_kms_pid" 2>/dev/null || true
  fatal 'continuous_real_Wayland_client_failed'
fi
if ! wait "$continuous_kms_pid"; then
  cat "$continuous_kms_log" "$continuous_server_log"
  kill "$continuous_server_pid" 2>/dev/null || true
  fatal 'continuous_real_KMS_receiver_failed'
fi
if ! wait "$continuous_server_pid"; then
  cat "$continuous_server_log"
  fatal 'continuous_Smithay_bridge_failed'
fi
kill "$continuous_tail_pid" 2>/dev/null || true
wait "$continuous_tail_pid" 2>/dev/null || true
cat "$continuous_client_log" "$continuous_kms_log" "$continuous_server_log"
for index in $(seq 1 12); do
  grep -q "^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index$" "$continuous_client_log" ||
    fatal "continuous_client_callback_$index_not_presented"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$continuous_server_log" ||
    fatal "continuous_Smithay_generation_$index_not_acknowledged"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$continuous_kms_log" ||
    fatal "continuous_real_CRTC_frame_$index_not_verified"
done
grep -q '^MELANIA_NATIVE_CONTINUOUS_WAYLAND_KMS_FRAMES_PASS=12' "$continuous_server_log" ||
  fatal 'continuous_Wayland_KMS_twelve_frames_not_completed'
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLIENT_12_FRAMES_PASS=true' "$continuous_client_log" ||
  fatal 'continuous_client_did_not_finish_twelve_commits'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=12' "$continuous_kms_log" ||
  fatal 'continuous_Rust_CRTC_verification_incomplete'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$continuous_kms_log" ||
  fatal 'continuous_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$continuous_kms_log" ||
  fatal 'continuous_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12$' "$continuous_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_continuous_kms_log_12'
rm -f "$continuous_server_log" "$continuous_kms_log" "$continuous_client_log"
report 'MELANIA_QEMU_NATIVE_CONTINUOUS_12_REAL_FRAMES_PASS=true'
report 'MELANIA_NATIVE_CONTINUOUS_COMPOSITOR_READY=false'

# ONE-PROCESS native integration proof: REAL Smithay Wayland server and
# Rust DRM/KMS presenter now share ONE melania-native process. No external
# melania-continuous-kms executable may be launched in this scenario.
integrated_server_log="$(mktemp -t melania-integrated-server-XXXXXX)"
integrated_client_log="$(mktemp -t melania-integrated-client-XXXXXX)"
tail -n +1 -f -s 0.05 "$integrated_server_log" > /dev/ttyS0 &
integrated_tail_pid=$!
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
  timeout --signal=TERM --kill-after=3s 72s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$integrated_server_log" 2>&1 &
integrated_server_pid=$!
integrated_socket=''
for attempt in $(seq 1 100); do
  integrated_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$integrated_server_log" | head -n 1)"
  [[ -n "$integrated_socket" ]] && break
  kill -0 "$integrated_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$integrated_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$integrated_server_log"; then
  cat "$integrated_server_log"
  kill "$integrated_server_pid" 2>/dev/null || true
  fatal 'integrated_Smithay_KMS_process_never_started'
fi
# Smithay rejects an offset beyond the FD at the protocol boundary,
# disconnecting that client. Run the actual GPU-FD negative client separately
# so it cannot prevent the independent positive 12-frame KMS acceptance.
integrated_oob_log="$(mktemp -t melania-integrated-oob-XXXXXX)"
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CLIENT_REJECT_OOB_OFFSET=YES_QEMU_VM \
  WAYLAND_DISPLAY="$integrated_socket" \
  timeout --signal=TERM --kill-after=3s 62s \
  "$continuous_client" > "$integrated_oob_log" 2>&1; then
  cat "$integrated_server_log" "$integrated_oob_log"
  kill "$integrated_server_pid" 2>/dev/null || true
  fatal 'isolated_real_GPU_offset_protocol_probe_failed'
fi
grep -Fqx 'MELANIA_QEMU_REAL_CLIENT_OOB_OFFSET_PROTOCOL_REJECTED=true' "$integrated_oob_log" ||
  fatal 'real_wayland_offset_protocol_disconnect_not_observed'
rm -f "$integrated_oob_log"
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CLIENT_REJECT_Y_INVERT=YES_QEMU_VM \
  MELANIA_QEMU_CLIENT_REJECT_SHORT_STRIDE=YES_QEMU_VM \
  WAYLAND_DISPLAY="$integrated_socket" \
  timeout --signal=TERM --kill-after=3s 62s \
  "$continuous_client" > "$integrated_client_log" 2>&1; then
  cat "$integrated_server_log" "$integrated_client_log"
  kill "$integrated_server_pid" 2>/dev/null || true
  fatal 'integrated_real_Wayland_client_failed'
fi
if ! wait "$integrated_server_pid"; then
  cat "$integrated_server_log" "$integrated_client_log"
  fatal 'integrated_real_Smithay_DRM_process_failed'
fi
kill "$integrated_tail_pid" 2>/dev/null || true
wait "$integrated_tail_pid" 2>/dev/null || true
# Actual second-process DRM/GBM/GLES producer sends kernel DMA-BUF FDs
# through the Wayland protocol. This importer rejects presentation until
# the native compositor has a real GPU scene and KMS lifetime integration.
for marker in \
  'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_NOT_PRESENTED=true'; do
  grep -Fqx "$marker" "$integrated_server_log" ||
    fatal "integrated_real_client_DMA_BUF_import_or_fail_closed_presentation_missing"
done
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_RELEASED_NO_KMS=true' "$integrated_client_log" ||
  fatal 'external_wayland_gpu_dma_buf_did_not_complete_release'
# A second real GBM plane from the same independent Wayland process must
# receive zwp_linux_buffer_params_v1.failed for Y_INVERT. No wl_surface
# commit, KMS receipt or fabricated callback is permitted for this probe.
grep -Fqx 'MELANIA_QEMU_REAL_CLIENT_Y_INVERT_REJECTED=true' "$integrated_client_log" ||
  fatal 'real_wayland_y_invert_dma_buf_rejection_not_observed'
grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_IMPORT_REFUSED=client DMA-BUF requires progressive non-inverted flags' "$integrated_server_log" ||
  fatal 'gpu_import_did_not_reject_real_y_invert_flag'
grep -Fqx 'MELANIA_QEMU_REAL_CLIENT_SHORT_STRIDE_REJECTED=true' "$integrated_client_log" ||
  fatal 'real_wayland_short_stride_dma_buf_rejection_not_observed'
grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_IMPORT_REFUSED=client DMA-BUF stride outside bounded packed-RGB layout' "$integrated_server_log" ||
  fatal 'gpu_import_did_not_reject_real_short_stride'
# Out-of-bounds offset was checked in a separate real client before this
# positive 12-frame KMS scenario; no fabricated importer log is asserted.
for index in $(seq 1 12); do
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$integrated_server_log" ||
    fatal "integrated_kernel_frame_$index_not_acknowledged"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$integrated_server_log" ||
    fatal "integrated_Wayland_frame_$index_not_retired"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index$" "$integrated_client_log" ||
    fatal "integrated_client_frame_$index_not_released"
done
grep -q '^MELANIA_RUST_KMS_FLIP_LEDGER_CONFIRMED=11$' "$integrated_server_log" ||
  fatal 'in-process presenter missing monotonic kernel flip receipts'
grep -q '^MELANIA_RUST_KMS_VBLANK_EVENT_ACK=12$' "$integrated_server_log" ||
  fatal 'in-process renderer missing real DRM vblank completion event'
grep -q '^MELANIA_RUST_KMS_TOPOLOGY_STABLE_OUTPUTS=1$' "$integrated_server_log" ||
  fatal 'integrated_DRM_topology_preflight_not_confirmed'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12$' "$integrated_server_log" ||
  fatal 'integrated_kernel_CRTC_connector_route_not_verified'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$integrated_server_log" ||
  fatal 'integrated_original_connector_not_restored'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$integrated_server_log" ||
  fatal 'integrated_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=12' "$integrated_server_log" ||
  fatal 'integrated_receiver_never_completed'
grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12' "$integrated_server_log" ||
  fatal 'integrated_Wayland_DRM_join_incomplete'
grep -q '^MELANIA_NATIVE_LIBSEAT_DRM_ACQUIRED=true' "$integrated_server_log" ||
  fatal 'integrated_DRM_card_not_acquired_through_libseat'
grep -q '^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' "$integrated_server_log" ||
  fatal 'integrated_KMS_primary_card_fd_not_verified_on_acquire'
grep -q '^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' "$integrated_server_log" ||
  fatal 'integrated_KMS_primary_card_fd_changed_before_release'
grep -q '^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' "$integrated_server_log" ||
  fatal 'integrated_libseat_DRM_card_not_closed_after_rollback'
rm -f "$integrated_server_log" "$integrated_client_log"
report 'MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_12_FRAMES_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Sustain 24 successive real Wayland/client buffer commits and kernel KMS
# acknowledgements inside ONE compositor process. This is a longer stress
# scenario, not an unbounded production session or a hardware VT-resume proof.
# The old twelve-frame acceptance remains unchanged and is checked above.
long_server_log="$(mktemp -t melania-integrated-long-server-XXXXXX)"
long_client_log="$(mktemp -t melania-integrated-long-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_QEMU_FRAME_TARGET=24 \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=24 \
  timeout --signal=TERM --kill-after=3s 110s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$long_server_log" 2>&1 &
long_server_pid=$!
long_socket=''
for attempt in $(seq 1 100); do
  long_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$long_server_log" | head -n 1)"
  [[ -n "$long_socket" ]] && break
  kill -0 "$long_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$long_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$long_server_log"; then
  cat "$long_server_log"
  kill "$long_server_pid" 2>/dev/null || true
  fatal 'long_integrated_Smithay_KMS_process_never_started'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 WAYLAND_DISPLAY="$long_socket" \
  timeout --signal=TERM --kill-after=3s 100s \
  "$continuous_client" > "$long_client_log" 2>&1; then
  cat "$long_server_log" "$long_client_log"
  kill "$long_server_pid" 2>/dev/null || true
  fatal 'long_integrated_real_Wayland_client_failed'
fi
if ! wait "$long_server_pid"; then
  cat "$long_server_log" "$long_client_log"
  fatal 'long_integrated_real_Smithay_DRM_process_failed'
fi
for index in $(seq 1 24); do
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$long_server_log" ||
    fatal "long_integrated_kernel_frame_${index}_not_acknowledged"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$long_server_log" ||
    fatal "long_integrated_Wayland_frame_${index}_not_retired"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index$" "$long_client_log" ||
    fatal "long_integrated_client_frame_${index}_not_released"
done
for marker in \
  'MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=24' \
  'MELANIA_RUST_KMS_ROLLBACK_ORIGINAL_ENCODER_VERIFIED=true' \
  'MELANIA_RUST_KMS_ORIGINAL_ENCODER_FRAME_ACK=24' \
  'MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' \
  'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' \
  'MELANIA_RUST_CONTINUOUS_FRAMES_PASS=24' \
  'MELANIA_RUST_KMS_CPU_STAGING_BUFFERS_REUSED=2' \
  'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=24' \
  'MELANIA_NATIVE_LIBSEAT_DRM_ACQUIRED=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true'; do
  grep -q "^${marker}$" "$long_server_log" || {
    cat "$long_server_log"
    fatal "long_integrated_missing_${marker}"
  }
done
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=24$' "$long_client_log" ||
  fatal 'long_integrated_client_extended_frames_not_completed'
rm -f "$long_server_log" "$long_client_log"
report 'MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_24_FRAMES_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage109: prove a real Smithay Wayland client-owned wl_shm scene is
# imported into a GLES texture, rendered into real GPU-backed GBM DMA-BUF
# scanout targets and presented by kernel DRM KMS. This is not the
# synthetic standalone GPU clear test or CPU dumb-buffer compositor.
gpu_scene_server_log="$(mktemp -t melania-gpu-scene-server-XXXXXX)"
gpu_scene_client_log="$(mktemp -t melania-gpu-scene-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_QEMU_FRAME_TARGET=24 \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=24 \
  timeout --signal=TERM --kill-after=3s 120s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$gpu_scene_server_log" 2>&1 &
gpu_scene_server_pid=$!
gpu_scene_socket=''
for attempt in $(seq 1 100); do
  gpu_scene_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gpu_scene_server_log" | head -n 1)"
  [[ -n "$gpu_scene_socket" ]] && break
  kill -0 "$gpu_scene_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gpu_scene_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$gpu_scene_server_log"; then
  cat "$gpu_scene_server_log"
  kill "$gpu_scene_server_pid" 2>/dev/null || true
  fatal 'GPU_Wayland_KMS_server_never_started'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 WAYLAND_DISPLAY="$gpu_scene_socket" \
  timeout --signal=TERM --kill-after=3s 105s \
  "$continuous_client" > "$gpu_scene_client_log" 2>&1; then
  cat "$gpu_scene_server_log" "$gpu_scene_client_log"
  kill "$gpu_scene_server_pid" 2>/dev/null || true
  fatal 'GPU_Wayland_scene_client_failed'
fi
if ! wait "$gpu_scene_server_pid"; then
  cat "$gpu_scene_server_log" "$gpu_scene_client_log"
  fatal 'GPU_Wayland_KMS_owner_failed'
fi
for index in $(seq 1 24); do
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE=$index$" "$gpu_scene_server_log" ||
    fatal "GPU_real_Wayland_scene_frame_${index}_not_on_CRTC"
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index$" "$gpu_scene_server_log" ||
    fatal "GPU_real_Wayland_scene_frame_${index}_missing_kernel_ack"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$gpu_scene_server_log" ||
    fatal "GPU_real_Wayland_frame_${index}_not_retired"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index$" "$gpu_scene_client_log" ||
    fatal "GPU_real_Wayland_client_${index}_not_released"
done
for marker in \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_READY=true' \
  'MELANIA_NATIVE_GPU_WAYLAND_DRM_TOPOLOGY_OUTPUTS=1' \
  'MELANIA_NATIVE_GPU_WAYLAND_FLIP_LEDGER=23' \
  'MELANIA_NATIVE_GPU_WAYLAND_GBM_BUFFERS_REUSED=2' \
  'MELANIA_NATIVE_GPU_WAYLAND_24_KMS_FRAMES_PASS=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=24' \
  'NATIVE_SESSION_READY=false'; do
  grep -q "^$marker$" "$gpu_scene_server_log" || {
    cat "$gpu_scene_server_log"
    fatal "GPU_Wayland_scene_missing_${marker}"
  }
done
rm -f "$gpu_scene_server_log" "$gpu_scene_client_log"
report 'MELANIA_QEMU_IN_PROCESS_WAYLAND_GBM_24_FRAMES_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage110: same REAL wl_shm -> GLES -> GBM -> DRM pipeline, but it must
# remain alive without an artificial frame budget or socket idle timeout.
# The signal is delivered to the real server; libseat owns the device and
# must release it only after the GPU presenter restores the old CRTC.
persist_gpu_server_log="$(mktemp -t melania-persist-gpu-server-XXXXXX)"
persist_gpu_client_log="$(mktemp -t melania-persist-gpu-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$persist_gpu_server_log" 2>&1 &
persist_gpu_server_pid=$!
persist_gpu_socket=''
for attempt in $(seq 1 100); do
  persist_gpu_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$persist_gpu_server_log" | head -n 1)"
  [[ -n "$persist_gpu_socket" ]] && break
  kill -0 "$persist_gpu_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$persist_gpu_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$persist_gpu_server_log"; then
  cat "$persist_gpu_server_log"
  kill -TERM "$persist_gpu_server_pid" 2>/dev/null || true
  fatal 'persistent_GPU_Wayland_server_not_ready'
fi
# The guest uses QEMU TCG software CPU/GPU emulation. Allow time for
# 48 *real* DRM event/GBM presentations plus the intentional 15s idle.
# Comments must stay OUTSIDE the backslash-continued environment assignment:
# otherwise Bash runs the client without its Wayland/48-frame parameters.
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=48 \
  MELANIA_QEMU_CONTINUOUS_CLIENT_IDLE_AFTER=24 MELANIA_QEMU_CONTINUOUS_CLIENT_IDENTICAL_AFTER=24 WAYLAND_DISPLAY="$persist_gpu_socket" \
  timeout --signal=TERM --kill-after=3s 240s \
  "$continuous_client" > "$persist_gpu_client_log" 2>&1; then
  cat "$persist_gpu_server_log" "$persist_gpu_client_log"
  kill -TERM "$persist_gpu_server_pid" 2>/dev/null || true
  fatal 'persistent_GPU_Wayland_client_failed'
fi
# A second idle hold after resuming and presenting 48 frames verifies
# both mid-session recovery and final quiet shutdown. In addition, the
# actual Wayland client paused for 15 seconds between frames 24 and 25.
sleep 15
if ! kill -0 "$persist_gpu_server_pid" 2>/dev/null; then
  cat "$persist_gpu_server_log" "$persist_gpu_client_log"
  fatal 'persistent_GPU_Wayland_exited_during_idle'
fi
kill -TERM "$persist_gpu_server_pid"
if ! wait "$persist_gpu_server_pid"; then
  cat "$persist_gpu_server_log" "$persist_gpu_client_log"
  fatal 'persistent_GPU_Wayland_signal_rollback_failed'
fi
for index in $(seq 1 48); do
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE=$index$" "$persist_gpu_server_log" || {
    cat "$persist_gpu_server_log" "$persist_gpu_client_log"
    fatal "persistent_GPU_Wayland_CRTC_frame_${index}_missing"
  }
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index$" "$persist_gpu_server_log" || {
    cat "$persist_gpu_server_log" "$persist_gpu_client_log"
    fatal "persistent_GPU_Wayland_kernel_ack_${index}_missing"
  }
  grep -q "^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index$" "$persist_gpu_client_log" || {
    cat "$persist_gpu_server_log" "$persist_gpu_client_log"
    fatal "persistent_GPU_Wayland_client_ack_${index}_missing"
  }
done
for marker in \
  'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' \
  'MELANIA_NATIVE_GPU_WAYLAND_GBM_BUFFERS_REUSED=2' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -q "^$marker$" "$persist_gpu_server_log" || {
    cat "$persist_gpu_server_log"
    fatal "persistent_GPU_Wayland_missing_${marker}"
  }
done
verify_persistent_exit_order "$persist_gpu_server_log"
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true$' "$persist_gpu_client_log" ||
  fatal 'GPU_Wayland_client_never_entered_idle'
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true$' "$persist_gpu_client_log" ||
  fatal 'GPU_Wayland_client_did_not_resume_after_idle'
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_IDENTICAL_CLIENT_FRAME25_ACKED=true$' "$persist_gpu_client_log" || fatal 'GPU_Wayland_same_frame_failed'
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_FLIP_LEDGER=47$' "$persist_gpu_server_log" ||
  fatal 'GPU_Wayland_kernel_flip_47_not_accepted'
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=48$' "$persist_gpu_client_log" ||
  fatal 'GPU_Wayland_client_did_not_complete_48_frames'
# The client commits exactly 48 frames. Destroying its wl_surface can
# legitimately damage the retained scene and cause an additional, genuinely
# kernel-presented cleanup frame before SIGTERM. The renderer is unbounded by
# design: require at least the 48 client frames, then audit *every* additional
# presentation instead of incorrectly demanding that the server stop at 48.
gpu_verified_frames="$(sed -n 's/^MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_STOPPED_FRAMES=//p' "$persist_gpu_server_log" | tail -n 1)"
if [[ ! "$gpu_verified_frames" =~ ^[0-9]+$ ]] ||
   ((gpu_verified_frames < 48 || gpu_verified_frames > 64)); then
  cat "$persist_gpu_server_log" "$persist_gpu_client_log"
  fatal "persistent_GPU_Wayland_invalid_terminal_frame_count_${gpu_verified_frames:-missing}"
fi
for index in $(seq 1 "$gpu_verified_frames"); do
  # Exactly one kernel-visible scanout and one acknowledged transfer per
  # index; duplicate or missing receipts must never be counted as success.
  if [[ "$(grep -cx "MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE=$index" "$persist_gpu_server_log")" != 1 ]] ||
     [[ "$(grep -cx "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index" "$persist_gpu_server_log")" != 1 ]]; then
    cat "$persist_gpu_server_log" "$persist_gpu_client_log"
    fatal "persistent_GPU_Wayland_unverified_terminal_frame_$index"
  fi
done
grep -qx "MELANIA_NATIVE_GPU_WAYLAND_FLIP_LEDGER=$((gpu_verified_frames - 1))" "$persist_gpu_server_log" || {
  cat "$persist_gpu_server_log" "$persist_gpu_client_log"
  fatal 'persistent_GPU_Wayland_final_kernel_flip_ledger_incomplete'
}
report "MELANIA_QEMU_PERSISTENT_GPU_VERIFIED_FRAMES=$gpu_verified_frames"
rm -f "$persist_gpu_server_log" "$persist_gpu_client_log"
report 'MELANIA_QEMU_IN_PROCESS_PERSISTENT_GPU_WAYLAND_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage114: genuine Wayland pointer serial -> client-requested TopLeft resize
# -> new owned wl_shm pixels -> verified GPU/GBM/DRM scanout.
auth_client=/mnt/melania-native/melania-auth-resize-client
[[ -x "$auth_client" ]] || fatal 'authenticated_resize_real_client_missing'
auth_server_log="$(mktemp -t melania-auth-resize-server-XXXXXX)"
auth_client_log="$(mktemp -t melania-auth-resize-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$auth_server_log" 2>&1 &
auth_server_pid=$!
auth_socket=''
for attempt in $(seq 1 100); do
  auth_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$auth_server_log" | head -n 1)"
  [[ -n "$auth_socket" ]] && break
  kill -0 "$auth_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$auth_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$auth_server_log"; then
  cat "$auth_server_log"
  kill -TERM "$auth_server_pid" 2>/dev/null || true
  fatal 'authenticated_resize_GPU_Wayland_server_not_ready'
fi
tail -n +1 -f -s 0.05 "$auth_server_log" > /dev/ttyS0 &
auth_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$auth_client_log" > /dev/ttyS0 &
auth_client_tail_pid=$!
if ! MELANIA_QEMU_AUTH_RESIZE_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$auth_socket" \
   timeout --signal=TERM --kill-after=3s 145s \
   "$auth_client" > "$auth_client_log" 2>&1; then
  cat "$auth_client_log" "$auth_server_log"
  kill -TERM "$auth_server_pid" 2>/dev/null || true
  fatal 'authenticated_resize_real_client_failed'
fi
kill -TERM "$auth_server_pid"
if ! wait "$auth_server_pid"; then
  cat "$auth_server_log" "$auth_client_log"
  fatal 'authenticated_resize_GPU_KMS_restore_failed'
fi
kill "$auth_server_tail_pid" "$auth_client_tail_pid" 2>/dev/null || true
wait "$auth_server_tail_pid" "$auth_client_tail_pid" 2>/dev/null || true
cat "$auth_client_log" "$auth_server_log"
for index in 1 2; do
  grep -q "^MELANIA_NATIVE_AUTH_RESIZE_FRAME$index""_ACK=true$" "$auth_client_log" ||
    fatal "authenticated_resize_client_frame$index""_KMS_callback_missing"
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE=$index$" "$auth_server_log" ||
    fatal "authenticated_resize_GPU_CRTC_frame$index""_missing"
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index$" "$auth_server_log" ||
    fatal "authenticated_resize_kernel_frame$index""_missing"
done
for marker in \
  'MELANIA_NATIVE_XDG_CLIENT_RESIZE_GRANTED=1 edge=TopLeft' \
  'MELANIA_NATIVE_AUTH_RESIZE_REQUEST_SENT=true' \
  'MELANIA_NATIVE_AUTH_RESIZE_FINAL_CONFIGURE_ACK=true' \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$marker" "$auth_server_log" "$auth_client_log" ||
    fatal "authenticated_resize_missing_$marker"
done
grep -Eq '^MELANIA_NATIVE_MANAGED_XDG_CLIENT_BUFFER_ACCEPTED=[1-9][0-9]*x[1-9][0-9]*$' "$auth_server_log" ||
  fatal 'authenticated_resize_client_pixels_not_ingested'
rm -f "$auth_server_log" "$auth_client_log"
report 'MELANIA_QEMU_AUTHENTICATED_XDG_RESIZE_REAL_KMS_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage120: genuine QMP USB Super+arrows -> XDG ACK -> client wl_shm
# -> real GBM/DRM scanout, screenshots and confirmed original CRTC restore.
snap_client=/mnt/melania-native/melania-super-snap-client
[[ -x "$snap_client" ]] || fatal 'super_snap_client_missing'
snap_server_log="$(mktemp -t melania-snap-server-XXXXXX)"
snap_client_log="$(mktemp -t melania-snap-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$snap_server_log" 2>&1 &
snap_server_pid=$!
snap_socket=''
for attempt in $(seq 1 100); do
  snap_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$snap_server_log" | head -n 1)"
  [[ -n "$snap_socket" ]] && break
  kill -0 "$snap_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$snap_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$snap_server_log"; then
  cat "$snap_server_log"
  kill -TERM "$snap_server_pid" 2>/dev/null || true
  fatal 'super_snap_GPU_wayland_not_ready'
fi
tail -n +1 -f -s 0.05 "$snap_server_log" > /dev/ttyS0 &
snap_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$snap_client_log" > /dev/ttyS0 &
snap_client_tail_pid=$!
report 'MELANIA_QEMU_SUPER_SNAP_STAGE_STARTED=true'
if ! MELANIA_QEMU_SUPER_SNAP_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$snap_socket" \
   timeout --signal=TERM --kill-after=3s 135s \
   "$snap_client" > "$snap_client_log" 2>&1; then
  cat "$snap_client_log" "$snap_server_log"
  kill -TERM "$snap_server_pid" 2>/dev/null || true
  fatal 'real_super_snap_client_failed'
fi
for frame in 1 2 3 4 5; do
  grep -q "^MELANIA_NATIVE_SNAP_CLIENT_FRAME$frame""_ACK=true$" "$snap_client_log" ||
    fatal "snap_client_frame_$frame""_missing"
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$frame$" "$snap_server_log" ||
    fatal "snap_GPU_CRTC_$frame""_missing"
done
for receipt in \
  'MELANIA_NATIVE_SNAP_CLIENT_XDG_HALF_ACK=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_XDG_RESTORE_ACK=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_XDG_RIGHT_THIRD_ACK=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_XDG_THIRD_RESTORE_ACK=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_HOST_RELEASE_ACK=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_MINIMIZE_KEYBOARD_LEAVE=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_ROLE_DESTROY_AFTER_MINIMIZE=true' \
  'MELANIA_NATIVE_SNAP_CLIENT_ALL_FIVE_REAL_FRAMES_PASS=true'; do
  grep -qx "$receipt" "$snap_client_log" || fatal "snap_client_missing_$receipt"
done
grep -q '^MELANIA_NATIVE_SUPER_SNAP_CONFIGURED=Some(LeftHalf) 640x800 at 0,0$' "$snap_server_log" ||
  fatal 'Super_Left_missing_real_XDG_configure'
grep -q '^MELANIA_NATIVE_SUPER_SNAP_CONFIGURED=None 360x224 at 160,120$' "$snap_server_log" ||
  fatal 'Super_Down_missing_real_XDG_restore'
grep -q '^MELANIA_NATIVE_SUPER_SNAP_CONFIGURED=Some(RightThird) 427x800 at 853,0$' "$snap_server_log" ||
  fatal 'Super_Shift_Right_missing_real_XDG_third'
[[ $(grep -c '^MELANIA_NATIVE_SUPER_SNAP_CONFIGURED=None 360x224 at 160,120$' "$snap_server_log") -ge 2 ]] ||
  fatal 'Super_Shift_Down_missing_real_XDG_restore'
grep -qx 'MELANIA_NATIVE_MANAGED_XDG_MINIMIZED=true' "$snap_server_log" ||
  fatal 'Super_Down_normal_did_not_minimize_live_XDG_role'
grep -qx 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=6' "$snap_server_log" ||
  fatal 'Super_Down_minimize_did_not_clear_real_KMS_frame6'
kill -TERM "$snap_server_pid"
if ! wait "$snap_server_pid"; then
  cat "$snap_server_log" "$snap_client_log"
  fatal 'snap_GPU_rollback_failed'
fi
kill "$snap_server_tail_pid" "$snap_client_tail_pid" 2>/dev/null || true
wait "$snap_server_tail_pid" "$snap_client_tail_pid" 2>/dev/null || true
for receipt in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$receipt" "$snap_server_log" || fatal "snap_rollback_missing_$receipt"
done
rm -f "$snap_server_log" "$snap_client_log"
report 'MELANIA_QEMU_SUPER_SNAP_USB_XDG_KMS5_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage121: actual QMP tablet left-button -> XDG move serial -> output edge
# -> configure/ACK -> client-owned shm -> GPU/GBM/DRM CRTC pixels.
# Only the disposable VM can exercise this, never a production login.
edge_client=/mnt/melania-native/melania-edge-drop-client
[[ -x "$edge_client" ]] || fatal 'edge_drop_real_client_missing'
edge_server_log="$(mktemp -t melania-edge-server-XXXXXX)"
edge_client_log="$(mktemp -t melania-edge-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$edge_server_log" 2>&1 &
edge_server_pid=$!
edge_socket=''
for attempt in $(seq 1 100); do
  edge_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$edge_server_log" | head -n 1)"
  [[ -n "$edge_socket" ]] && break
  kill -0 "$edge_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$edge_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$edge_server_log"; then
  cat "$edge_server_log"
  kill -TERM "$edge_server_pid" 2>/dev/null || true
  fatal 'real_edge_drop_wayland_GPU_server_missing'
fi
tail -n +1 -f -s 0.05 "$edge_server_log" > /dev/ttyS0 &
edge_tail_server_pid=$!
tail -n +1 -f -s 0.05 "$edge_client_log" > /dev/ttyS0 &
edge_tail_client_pid=$!
report 'MELANIA_QEMU_EDGE_DROP_STAGE_STARTED=true'
if ! MELANIA_QEMU_EDGE_DROP_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$edge_socket" \
   timeout --signal=TERM --kill-after=3s 135s \
   "$edge_client" > "$edge_client_log" 2>&1; then
  cat "$edge_client_log" "$edge_server_log"
  kill -TERM "$edge_server_pid" 2>/dev/null || true
  fatal 'real_edge_drop_client_failed'
fi
for receipt in \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_MOVE_REQUESTED=true' \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_XDG_HALF_ACK=true' \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_FRAME1_ACK=true' \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_FRAME2_ACK=true' \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_HOST_RELEASE_ACK=true' \
  'MELANIA_NATIVE_EDGE_DROP_CLIENT_TWO_REAL_FRAMES_PASS=true'; do
  grep -qx "$receipt" "$edge_client_log" ||
    fatal "edge_drop_missing_real_client_$receipt"
done
grep -q '^MELANIA_NATIVE_XDG_CLIENT_MOVE_GRANTED=1$' "$edge_server_log" ||
  fatal 'edge_drop_move_was_not_authenticated'
grep -q '^MELANIA_NATIVE_EDGE_DROP_REQUEST=1 Snap(LeftHalf)$' "$edge_server_log" ||
  fatal 'edge_drop_compositor_did_not_snap_to_real_left_edge'
grep -q '^MELANIA_NATIVE_MANAGED_XDG_CLIENT_BUFFER_ACCEPTED=640x800$' "$edge_server_log" ||
  fatal 'edge_drop_client_owned_shm_not_accepted'
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=1$' "$edge_server_log" ||
  fatal 'edge_drop_initial_kernel_CRTC_missing'
grep -Eq '^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=([2-9]|[1-9][0-9]+)$' "$edge_server_log" ||
  fatal 'edge_drop_second_kernel_CRTC_missing'
kill -TERM "$edge_server_pid"
if ! wait "$edge_server_pid"; then
  cat "$edge_server_log" "$edge_client_log"
  fatal 'edge_drop_KMS_connector_restore_failed'
fi
kill "$edge_tail_server_pid" "$edge_tail_client_pid" 2>/dev/null || true
wait "$edge_tail_server_pid" "$edge_tail_client_pid" 2>/dev/null || true
for receipt in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$receipt" "$edge_server_log" ||
    fatal "edge_drop_kernel_rollback_missing_$receipt"
done
rm -f "$edge_server_log" "$edge_client_log"
report 'MELANIA_QEMU_EDGE_DROP_XDG_REAL_CRTC_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage116: real USB Alt+Tab cycles two genuine Wayland clients. Unlike
# model-only tests, the client must receive wl_keyboard.Enter(B), then (A).
# The compositor must raise A and present the *owned* wl_shm scene at CRTC13.
# Keep KMS persistent solely within the disposable QEMU guest; libseat VT
# and original atomic output state must be restored on SIGTERM.
alt_client=/mnt/melania-native/melania-two-continuous-client
alt_server_log="$(mktemp -t melania-native-alt-tab-server-XXXXXX)"
alt_client_log="$(mktemp -t melania-native-alt-tab-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$alt_server_log" 2>&1 &
alt_server_pid=$!
alt_socket=''
for attempt in $(seq 1 100); do
  alt_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$alt_server_log" | head -n 1)"
  [[ -n "$alt_socket" ]] && break
  kill -0 "$alt_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$alt_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$alt_server_log"; then
  cat "$alt_server_log"
  kill -TERM "$alt_server_pid" 2>/dev/null || true
  fatal 'real_USB_Alt_Tab_managed_GPU_Wayland_server_missing'
fi
tail -n +1 -f -s 0.05 "$alt_server_log" > /dev/ttyS0 &
alt_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$alt_client_log" > /dev/ttyS0 &
alt_client_tail_pid=$!
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_ALT_TAB_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$alt_socket" \
      timeout --signal=TERM --kill-after=3s 130s \
      "$alt_client" > "$alt_client_log" 2>&1; then
  cat "$alt_client_log" "$alt_server_log"
  kill -TERM "$alt_server_pid" 2>/dev/null || true
  fatal 'real_Alt_Tab_client_keyboard_focus_failed'
fi
# CRTC13 must already have reached kernel confirmation while both clients
# remained mapped for the host's independent QMP physical screen capture.
grep -q '^MELANIA_NATIVE_ALT_TAB_TWO_REAL_KEYBOARD_ENTERS_PASS=true' "$alt_client_log" ||
  fatal 'real_Wayland_keyboard_enter_B_then_A_not_observed'
grep -q '^MELANIA_NATIVE_ALT_F4_REAL_XDG_CLOSE_PASS=true' "$alt_client_log" ||
  fatal 'real_Alt_F4_XDG_close_not_received'
grep -q '^MELANIA_NATIVE_KEYBOARD_ALT_F4_CLOSE_REQUESTED=1$' "$alt_server_log" ||
  fatal 'real_Alt_F4_not_routed_to_focused_XDG_window'
grep -q '^MELANIA_NATIVE_KEYBOARD_ALT_TAB_FOCUS=2$' "$alt_server_log" ||
  fatal 'USB_Alt_Tab_B_not_focused'
grep -q '^MELANIA_NATIVE_KEYBOARD_ALT_TAB_FOCUS=1$' "$alt_server_log" ||
  fatal 'USB_Alt_Tab_A_not_focused'
grep -q '^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=13$' "$alt_server_log" ||
  fatal 'real_Alt_Tab_gpu_CRTC13_not_confirmed'
kill -TERM "$alt_server_pid"
if ! wait "$alt_server_pid"; then
  cat "$alt_server_log" "$alt_client_log"
  fatal 'Alt_Tab_GPU_KMS_original_CRTC_restore_failed'
fi
kill "$alt_server_tail_pid" "$alt_client_tail_pid" 2>/dev/null || true
wait "$alt_server_tail_pid" "$alt_client_tail_pid" 2>/dev/null || true
for marker in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$marker" "$alt_server_log" ||
    fatal "Alt_Tab_virtual_GPU_restore_missing_$marker"
done
rm -f "$alt_server_log" "$alt_client_log"
report 'MELANIA_QEMU_REAL_USB_ALT_TAB_WAYLAND_KMS_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage129: genuine QEMU USB Super+S/Shift+S/PageUp/PageDown reaches
# native libinput -> Smithay XDG tabs -> owned wl_shm scene -> KMS flip.
# A separate host QMP watcher checks the ACTUAL virtual CRTC pixels after
# the two client windows were really mapped and each frame was acknowledged.
# Do not run this scenario on the normal login session or use fake Wayland keys.
tab_client=/mnt/melania-native/melania-two-continuous-client
tab_server_log="$(mktemp -t melania-native-tabs-server-XXXXXX)"
tab_client_log="$(mktemp -t melania-native-tabs-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_NATIVE_TAB_STACKS=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$tab_server_log" 2>&1 &
tab_server_pid=$!
tab_socket=''
for attempt in $(seq 1 100); do
  tab_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$tab_server_log" | head -n 1)"
  [[ -n "$tab_socket" ]] && break
  kill -0 "$tab_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$tab_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$tab_server_log"; then
  cat "$tab_server_log"
  kill -TERM "$tab_server_pid" 2>/dev/null || true
  fatal 'real_tab_stack_Wayland_KMS_guest_start_failed'
fi
tail -n +1 -f -s 0.05 "$tab_server_log" > /dev/ttyS0 &
tab_tail_server_pid=$!
tail -n +1 -f -s 0.05 "$tab_client_log" > /dev/ttyS0 &
tab_tail_client_pid=$!
report 'MELANIA_QEMU_REAL_TAB_STACK_STAGE_STARTED=true'
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_TAB_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$tab_socket" \
      timeout --signal=TERM --kill-after=3s 150s \
      "$tab_client" > "$tab_client_log" 2>&1; then
  cat "$tab_client_log" "$tab_server_log"
  kill -TERM "$tab_server_pid" 2>/dev/null || true
  fatal 'real_Wayland_USB_tab_client_failed'
fi
grep -q '^MELANIA_QEMU_TAB_REAL_USB_RELEASE=F8$' "$tab_client_log" ||
  fatal 'tab_stack_real_keyboard_release_missing'
grep -q '^MELANIA_QEMU_TAB_TWO_WL_KEYBOARD_ENTERS_PASS=true$' "$tab_client_log" ||
  fatal 'tab_stack_focus_B_then_A_not_received_by_real_clients'
for receipt in \
  'MELANIA_NATIVE_TAB_STACKING=true id=1' \
  'MELANIA_NATIVE_TAB_ATTACHED=1:2' \
  'MELANIA_NATIVE_TAB_ACTIVE=2' \
  'MELANIA_NATIVE_TAB_ACTIVE=1' \
  'MELANIA_NATIVE_TAB_STACKING=false id=1' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=13' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=14' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=15' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=16'; do
  grep -qx "$receipt" "$tab_server_log" ||
    fatal "tab_stack_actual_XDG_KMS_missing_$receipt"
done
kill -TERM "$tab_server_pid"
if ! wait "$tab_server_pid"; then
  cat "$tab_server_log" "$tab_client_log"
  fatal 'tab_stack_original_KMS_CRTC_restore_failed'
fi
kill "$tab_tail_server_pid" "$tab_tail_client_pid" 2>/dev/null || true
wait "$tab_tail_server_pid" "$tab_tail_client_pid" 2>/dev/null || true
for receipt in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$receipt" "$tab_server_log" ||
    fatal "tab_stack_kernel_resource_rollback_missing_$receipt"
done
rm -f "$tab_server_log" "$tab_client_log"
report 'MELANIA_QEMU_NATIVE_REAL_TAB_STACK_USB_KMS_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage130: real physical QMP USB tablet motion over two distinct retained
# XDG toplevels, no click and no alt-tab. Verify wl_keyboard Enter B then A,
# visible client-owned pixels on the already-ACKed KMS CRTC12, and VT/DRM
# rollback. Sloppy focus remains guest-only and disabled by default.
hover_server_log="$(mktemp -t melania-native-hover-server-XXXXXX)"
hover_client_log="$(mktemp -t melania-native-hover-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_NATIVE_FOCUS_FOLLOWS_POINTER=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$hover_server_log" 2>&1 &
hover_server_pid=$!
hover_socket=''
for attempt in $(seq 1 100); do
  hover_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$hover_server_log" | head -n 1)"
  [[ -n "$hover_socket" ]] && break
  kill -0 "$hover_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$hover_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$hover_server_log"; then
  cat "$hover_server_log"
  kill -TERM "$hover_server_pid" 2>/dev/null || true
  fatal 'real_USB_hover_GPU_Wayland_server_not_started'
fi
tail -n +1 -f -s 0.05 "$hover_server_log" > /dev/ttyS0 &
hover_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$hover_client_log" > /dev/ttyS0 &
hover_client_tail_pid=$!
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_HOVER_FOCUS_CLIENT=YES_QEMU_VM \
      WAYLAND_DISPLAY="$hover_socket" \
      timeout --signal=TERM --kill-after=3s 130s \
      "$alt_client" > "$hover_client_log" 2>&1; then
  cat "$hover_client_log" "$hover_server_log"
  kill -TERM "$hover_server_pid" 2>/dev/null || true
  fatal 'real_USB_hover_two_client_keyboard_focus_failed'
fi
grep -qx 'MELANIA_NATIVE_HOVER_FOCUS_TWO_REAL_KEYBOARD_ENTERS_PASS=true' "$hover_client_log" ||
  fatal 'real_hover_Wayland_Enter_B_then_A_missing'
grep -qx 'MELANIA_NATIVE_FOCUS_FOLLOWS_POINTER=2' "$hover_server_log" ||
  fatal 'USB_hover_B_not_focused_on_topmost_XDG'
grep -qx 'MELANIA_NATIVE_FOCUS_FOLLOWS_POINTER=1' "$hover_server_log" ||
  fatal 'USB_hover_A_not_focused_on_topmost_XDG'
grep -qx 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=12' "$hover_server_log" ||
  fatal 'real_hover_client_CRTC12_not_confirmed'
kill -TERM "$hover_server_pid"
if ! wait "$hover_server_pid"; then
  cat "$hover_server_log" "$hover_client_log"
  fatal 'hover_GPU_KMS_original_CRTC_restore_failed'
fi
kill "$hover_server_tail_pid" "$hover_client_tail_pid" 2>/dev/null || true
wait "$hover_server_tail_pid" "$hover_client_tail_pid" 2>/dev/null || true
for marker in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$marker" "$hover_server_log" ||
    fatal "hover_virtual_GPU_rollback_missing_$marker"
done
rm -f "$hover_server_log" "$hover_client_log"
report 'MELANIA_QEMU_HOVER_FOCUS_REAL_WAYLAND_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage136: REAL USB Super+S/Shift+S/Y -> XDG group-size serials ->
# two independent Wayland wl_shm commits -> one atomic CRTC repaint.
# Every selected tab is checked through actual QMP framebuffer pixels.
# The combined mode is opt-in only in this isolated disposable QEMU VT.
combined_server_log="$(mktemp -t melania-combined-server-XXXXXX)"
combined_client_log="$(mktemp -t melania-combined-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_NATIVE_TAB_STACKS=YES_QEMU_VM \
MELANIA_NATIVE_AUTO_TILING=YES_QEMU_VM \
MELANIA_NATIVE_COMBINED_TAB_TILING=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$combined_server_log" 2>&1 &
combined_server_pid=$!
combined_socket=''
for attempt in $(seq 1 100); do
  combined_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$combined_server_log" | head -n 1)"
  [[ -n "$combined_socket" ]] && break
  kill -0 "$combined_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$combined_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$combined_server_log"; then
  cat "$combined_server_log"
  kill -TERM "$combined_server_pid" 2>/dev/null || true
  fatal 'combined_tab_real_KMS_guest_start_failed'
fi
tail -n +1 -f -s 0.05 "$combined_server_log" > /dev/ttyS0 &
combined_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$combined_client_log" > /dev/ttyS0 &
combined_client_tail_pid=$!
report 'MELANIA_QEMU_COMBINED_TAB_STAGE_STARTED=true'
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
      MELANIA_QEMU_COMBINED_TAB_CLIENT=YES_QEMU_VM \
      WAYLAND_DISPLAY="$combined_socket" \
      timeout --signal=TERM --kill-after=3s 175s \
      "$tab_client" > "$combined_client_log" 2>&1; then
  cat "$combined_client_log" "$combined_server_log"
  kill -TERM "$combined_server_pid" 2>/dev/null || true
  fatal 'combined_tab_real_Wayland_client_failed'
fi
for marker in \
  'MELANIA_QEMU_COMBINED_TAB_TWO_REAL_XDG_ACKS=true' \
  'MELANIA_QEMU_COMBINED_TAB_TWO_OWNED_SHM_CALLBACKS=true' \
  'MELANIA_QEMU_COMBINED_TAB_TWO_REAL_KEYBOARD_ENTERS_PASS=true'; do
  grep -qx "$marker" "$combined_client_log" ||
    fatal "combined_tab_real_client_missing_$marker"
done
for marker in \
  'MELANIA_NATIVE_TAB_STACKING=true id=1' \
  'MELANIA_NATIVE_TAB_ATTACHED=1:2' \
  'MELANIA_NATIVE_AUTO_TILING_ENABLED=true' \
  'MELANIA_NATIVE_COMBINED_TILING_ARMED=1 clients=2' \
  'MELANIA_NATIVE_TAB_RESIZE_ATOMIC_SCENE_READY=1 clients=2' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=14' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=15' \
  'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=16'; do
  grep -qx "$marker" "$combined_server_log" ||
    fatal "combined_tab_real_server_missing_$marker"
done
if grep -q '^MELANIA_NATIVE_COMBINED_TILING_TIMEOUT=' "$combined_server_log"; then
  fatal 'combined_tab_xdg_or_pixel_transaction_timed_out'
fi
kill -TERM "$combined_server_pid"
if ! wait "$combined_server_pid"; then
  cat "$combined_server_log" "$combined_client_log"
  fatal 'combined_tab_real_GPU_CRTC_restore_failed'
fi
kill "$combined_server_tail_pid" "$combined_client_tail_pid" 2>/dev/null || true
wait "$combined_server_tail_pid" "$combined_client_tail_pid" 2>/dev/null || true
for marker in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$marker" "$combined_server_log" ||
    fatal "combined_tab_kernel_rollback_missing_$marker"
done
rm -f "$combined_server_log" "$combined_client_log"
report 'MELANIA_QEMU_NATIVE_COMBINED_TAB_TILING_REAL_CRTC_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage118: real XDG parent + child popup mapped on the disposable
# one-process GPU/GBM/DRM path. QMP must capture both populated and cleared
# CRTC pixels, never a mock or configure-only image.
real_popup_client=/mnt/melania-native/melania-real-popup-client
[[ -x "$real_popup_client" ]] || fatal 'real_popup_test_client_missing'
popup_server_log="$(mktemp -t melania-native-popup-server-XXXXXX)"
popup_client_log="$(mktemp -t melania-native-popup-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$popup_server_log" 2>&1 &
popup_server_pid=$!
popup_socket=''
for attempt in $(seq 1 100); do
  popup_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$popup_server_log" | head -n 1)"
  [[ -n "$popup_socket" ]] && break
  kill -0 "$popup_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$popup_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$popup_server_log"; then
  cat "$popup_server_log"
  kill -TERM "$popup_server_pid" 2>/dev/null || true
  fatal 'real_popup_GPU_Wayland_server_not_ready'
fi
tail -n +1 -f -s 0.05 "$popup_server_log" > /dev/ttyS0 &
popup_server_tail_pid=$!
tail -n +1 -f -s 0.05 "$popup_client_log" > /dev/ttyS0 &
popup_client_tail_pid=$!
report 'MELANIA_QEMU_REAL_XDG_POPUP_STAGE118_STARTED=true'
if ! MELANIA_QEMU_XDG_POPUP_CLIENT=YES_QEMU_VM \
      MELANIA_QEMU_XDG_POPUP_GRAB=YES_QEMU_VM WAYLAND_DISPLAY="$popup_socket" \
   timeout --signal=TERM --kill-after=3s 100s \
   "$real_popup_client" > "$popup_client_log" 2>&1; then
  cat "$popup_client_log" "$popup_server_log"
  kill -TERM "$popup_server_pid" 2>/dev/null || true
  fatal 'real_xdg_popup_client_failed'
fi
for index in 1 2 3; do
  grep -q "^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$index$" "$popup_server_log" ||
    fatal "real_popup_kernel_CRTC_frame$index""_absent"
done
for index in 1 2; do
  grep -q "^MELANIA_NATIVE_REAL_POPUP_CLIENT_FRAME$index""_ACK=true$" "$popup_client_log" ||
    fatal "real_popup_client_frame$index""_callback_absent"
done
grep -q '^MELANIA_NATIVE_XDG_POPUP_CLIENT_BUFFER_ACCEPTED=180x100$' "$popup_server_log" ||
  fatal 'real_popup_client_owned_buffer_not_imported'
grep -q '^MELANIA_NATIVE_REAL_POPUP_CONFIGURE_ACK=280,115 180x100$' "$popup_client_log" ||
  fatal 'real_popup_xdg_positioner_ACK_not_received'
grep -q '^MELANIA_NATIVE_REAL_POPUP_CLIENT_DESTROYED=true$' "$popup_client_log" ||
  fatal 'real_popup_client_never_destroyed_role'
grep -q '^MELANIA_NATIVE_REAL_POPUP_CLIENT_POPUP_DONE_AFTER_ESCAPE=true$' "$popup_client_log" ||
  fatal 'real_popup_client_did_not_receive_popup_done'
grep -q '^MELANIA_NATIVE_XDG_POPUP_ESCAPE_DISMISSED=2$' "$popup_server_log" ||
  fatal 'real_usb_escape_did_not_dismiss_focused_popup'
kill -TERM "$popup_server_pid"
if ! wait "$popup_server_pid"; then
  cat "$popup_server_log" "$popup_client_log"
  fatal 'real_popup_GPU_KMS_restore_failed'
fi
kill "$popup_server_tail_pid" "$popup_client_tail_pid" 2>/dev/null || true
wait "$popup_server_tail_pid" "$popup_client_tail_pid" 2>/dev/null || true
for marker in \
  'MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true' \
  'MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -qx "$marker" "$popup_server_log" ||
    fatal "real_popup_kernel_restore_missing_$marker"
done
rm -f "$popup_server_log" "$popup_client_log"
report 'MELANIA_QEMU_REAL_XDG_POPUP_KMS3_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage105: an actual ONE-PROCESS QEMU DRM/Wayland compositor must remain
# alive after its 24th real client frame. SIGTERM triggers orderly stream
# EOF, verified original CRTC/connector rollback and libseat device release.
# No receiver frame budget or compositor frame target is permitted.
persistent_server_log="$(mktemp -t melania-persistent-server-XXXXXX)"
persistent_client_log="$(mktemp -t melania-persistent-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$persistent_server_log" 2>&1 &
persistent_server_pid=$!
persistent_socket=''
for attempt in $(seq 1 100); do
  persistent_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$persistent_server_log" | head -n 1)"
  [[ -n "$persistent_socket" ]] && break
  kill -0 "$persistent_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$persistent_socket" ]] ||
   ! grep -q '^MELANIA_NATIVE_PERSISTENT_KMS_STARTED=true' "$persistent_server_log"; then
  cat "$persistent_server_log"
  kill -TERM "$persistent_server_pid" 2>/dev/null || true
  fatal 'persistent_integrated_Smithay_KMS_process_never_started'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 WAYLAND_DISPLAY="$persistent_socket" \
  timeout --signal=TERM --kill-after=3s 100s \
  "$continuous_client" > "$persistent_client_log" 2>&1; then
  cat "$persistent_server_log" "$persistent_client_log"
  kill -TERM "$persistent_server_pid" 2>/dev/null || true
  fatal 'persistent_Wayland_client_failed'
fi
# A fixed-length receiver would have exited after frame 24. A receiver
# retaining its historical 12-second read timeout would also terminate
# during this deliberate idle gap. The real Wayland/KMS server must survive.
sleep 15
if ! kill -0 "$persistent_server_pid" 2>/dev/null; then
  cat "$persistent_server_log" "$persistent_client_log"
  fatal 'persistent_Smithay_exited_at_twenty_four_frames'
fi
report 'MELANIA_QEMU_PERSISTENT_IDLE_OVER_12_SECONDS_PASS=true'
kill -TERM "$persistent_server_pid"
if ! wait "$persistent_server_pid"; then
  cat "$persistent_server_log" "$persistent_client_log"
  fatal 'persistent_sigterm_CRTC_rollback_or_libseat_release_failed'
fi
for index in $(seq 1 24); do
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$persistent_server_log" ||
    fatal "persistent_kernel_frame_${index}_not_acknowledged"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$persistent_server_log" ||
    fatal "persistent_Wayland_frame_${index}_not_retired"
done
for marker in \
  'MELANIA_NATIVE_PERSISTENT_KMS_STARTED=true' \
  'MELANIA_RUST_KMS_FLIP_LEDGER_CONFIRMED=23' \
  'MELANIA_RUST_KMS_VBLANK_EVENT_ACK=24' \
  'MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=24' \
  'MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' \
  'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_ACQUIRED=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' \
  'NATIVE_SESSION_READY=false'; do
  grep -q "^$marker$" "$persistent_server_log" || {
    cat "$persistent_server_log"
    fatal "persistent_KMS_missing_${marker}"
  }
done
verify_persistent_exit_order "$persistent_server_log"
grep -Eq '^MELANIA_RUST_PERSISTENT_KMS_STOPPED_FRAMES=[0-9]+$' "$persistent_server_log" ||
  fatal 'persistent_receiver_missing_orderly_EOF_count'
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=24$' "$persistent_client_log" ||
  fatal 'persistent_client_missed_real_ack'
rm -f "$persistent_server_log" "$persistent_client_log"
report 'MELANIA_QEMU_IN_PROCESS_PERSISTENT_KMS_SIGTERM_ROLLBACK_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

# Stage105b: kernel uevent through the real udev monitor during the drain
# of a verified but unacknowledged KMS frame. Emitting "change" on the
# disposable guest's existing card does not unplug a real monitor or switch VT.
(
  dir="$(mktemp -d -t melania-kms-revoke-XXXXXX)"
  server_pid='' client_pid=''
  trap 'for pid in "$client_pid" "$server_pid"; do
          [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true
        done
        cat "$dir/server.log" "$dir/client.log" 2>/dev/null || true
        rm -rf "$dir"' EXIT
  await_marker() {
    local expression="$1"
    for attempt in $(seq 1 200); do
      grep -Eq "$expression" "$dir/server.log" && return 0
      kill -0 "$server_pid" 2>/dev/null || return 1
      sleep .025
    done
    return 1
  }
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_KMS_REVOKE_DRAIN_PROBE=YES_DISPOSABLE_QEMU \
    "$continuous_server" --experimental-wayland-seat < /dev/tty1 > "$dir/server.log" 2>&1 &
  server_pid=$!
  await_marker '^MELANIA_NATIVE_WAYLAND_SOCKET_READY=.+$' ||
    fatal 'revocation_drain_server_not_ready'
  socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dir/server.log" | head -n 1)"
  card="$(sed -n 's|^MELANIA_NATIVE_SEAT_DRM_CARD=/dev/dri/||p' "$dir/server.log" | head -n 1)"
  [[ "$card" =~ ^card[0-9]+$ && -e "/sys/class/drm/$card/uevent" ]] ||
    fatal 'revocation_drain_missing_selected_drm_card'
  MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 WAYLAND_DISPLAY="$socket" \
    timeout --signal=TERM --kill-after=2s 20s "$continuous_client" > "$dir/client.log" 2>&1 &
  client_pid=$!
  await_marker '^MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true$' ||
    fatal 'revocation_drain_never_held_real_kernel_receipt'
  kill -TERM "$server_pid"
  await_marker '^MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=true$' ||
    fatal 'revocation_drain_not_pending_at_signal'
  timeout 3s udevadm trigger --action=change --subsystem-match=drm --sysname-match="$card" ||
    fatal 'revocation_drain_drm_uevent_not_sent'
  for attempt in $(seq 1 240); do
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .05
  done
  if kill -0 "$server_pid" 2>/dev/null; then
    fatal 'revocation_drain_server_did_not_exit'
  fi
  if wait "$server_pid"; then
    fatal 'revocation_drain_incorrectly_exited_cleanly'
  fi
  server_pid=''
  if wait "$client_pid"; then
    fatal 'revocation_drain_client_incorrectly_received_frames'
  fi
  client_pid=''
  verify_revoked_drain_order "$dir/server.log" ||
    fatal 'revocation_drain_receipts_missing_or_out_of_order'
)
report 'MELANIA_QEMU_PERSISTENT_KMS_DRM_CHANGE_DRAIN_PASS=true'

run_prepared_vt_probe

# Stage48: two INDEPENDENT xdg_toplevel surfaces alternate twelve real
# wl_shm commits. Every one requires real KMS FB_ID, frame.done and release.
# The final QMP screendump must show BOTH retained client images.
two_continuous_client=/mnt/melania-native/melania-two-continuous-client
[[ -x "$two_continuous_client" ]] || fatal 'two_window_continuous_client_missing'
two_server_log="$(mktemp -t melania-continuous-two-server-XXXXXX)"
two_kms_log="$(mktemp -t melania-continuous-two-kms-XXXXXX)"
two_client_log="$(mktemp -t melania-continuous-two-client-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 79s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$two_server_log" 2>&1 &
two_server_pid=$!
two_socket=''
for attempt in $(seq 1 100); do
  two_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$two_server_log" | head -n 1)"
  [[ -n "$two_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$two_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$two_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$two_server_log"
  fatal 'continuous_two_Wayland_bridge_unavailable'
fi
# A guest-to-serial tail exposes the live KMS activation to the host's QMP
# watcher BEFORE the receiver retires this framebuffer and restores the CRTC.
tail -n +1 -f -s 0.05 "$two_kms_log" > /dev/ttyS0 &
two_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 72s \
  "$continuous_kms" < /dev/tty1 > "$two_kms_log" 2>&1 &
two_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$two_kms_log" && break
  kill -0 "$two_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$two_kms_log"; then
  cat "$two_kms_log" "$two_server_log"
  kill "$two_server_pid" "$two_kms_pid" 2>/dev/null || true
  fatal 'continuous_two_Rust_KMS_unavailable'
fi
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM WAYLAND_DISPLAY="$two_socket" \
  timeout --signal=TERM --kill-after=3s 68s \
  "$two_continuous_client" > "$two_client_log" 2>&1; then
  cat "$two_client_log" "$two_kms_log" "$two_server_log"
  kill "$two_server_pid" "$two_kms_pid" 2>/dev/null || true
  fatal 'two_real_continuous_Wayland_clients_failed'
fi
if ! wait "$two_kms_pid"; then
  cat "$two_kms_log" "$two_server_log"
  kill "$two_server_pid" 2>/dev/null || true
  fatal 'two_real_continuous_KMS_receiver_failed'
fi
if ! wait "$two_server_pid"; then
  cat "$two_server_log"
  fatal 'two_real_continuous_Smithay_failed'
fi
kill "$two_tail_pid" 2>/dev/null || true
wait "$two_tail_pid" 2>/dev/null || true
cat "$two_client_log" "$two_kms_log" "$two_server_log"
grep -q '^MELANIA_NATIVE_CONTINUOUS_TWO_XDG_CONFIGURED=true' "$two_client_log" ||
  fatal 'two_distinct_xdg_toplevels_not_configured'
for index in $(seq 1 12); do
  expected_window=A
  ((index%2==0)) && expected_window=B
  grep -q "^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=$index window=$expected_window$" "$two_client_log" ||
    fatal "two_window_callback_$index_missing"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$two_server_log" ||
    fatal "two_window_Rust_scheduler_ACK_$index_missing"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$two_kms_log" ||
    fatal "two_window_real_KMS_$index_missing"
done
grep -q '^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_12_FRAMES_PASS=true' "$two_client_log" ||
  fatal 'two_window_client_12_commits_incomplete'
grep -q '^MELANIA_NATIVE_CONTINUOUS_WAYLAND_KMS_FRAMES_PASS=12' "$two_server_log" ||
  fatal 'two_window_Smithay_12_callbacks_incomplete'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=12' "$two_kms_log" ||
  fatal 'two_window_KMS_12_FBs_not_presented'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$two_kms_log" ||
  fatal 'two_window_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$two_kms_log" ||
  fatal 'two_window_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12$' "$two_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_two_kms_log_12'
rm -f "$two_server_log" "$two_kms_log" "$two_client_log"
report 'MELANIA_QEMU_NATIVE_CONTINUOUS_TWO_WINDOWS_PASS=true'

# Stage49: true xdg destruction after frame12, compositor-only close frame13,
# and a different xdg_toplevel in recycled slot1 on frame14. B must survive.
reopen_server_log="$(mktemp -t melania-continuous-reopen-server-XXXXXX)"
reopen_kms_log="$(mktemp -t melania-continuous-reopen-kms-XXXXXX)"
reopen_client_log="$(mktemp -t melania-continuous-reopen-client-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_REOPEN=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 85s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$reopen_server_log" 2>&1 &
reopen_server_pid=$!
reopen_socket=''
for attempt in $(seq 1 100); do
  reopen_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$reopen_server_log" | head -n 1)"
  [[ -n "$reopen_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$reopen_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$reopen_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$reopen_server_log"
  fatal 'continuous_reopen_Wayland_bridge_unavailable'
fi
# Serial marker is emitted while the virtual CRTC still scans out frames13/14.
tail -n +1 -f -s 0.05 "$reopen_kms_log" > /dev/ttyS0 &
reopen_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=14 \
MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_REOPEN=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 77s \
  "$continuous_kms" < /dev/tty1 > "$reopen_kms_log" 2>&1 &
reopen_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$reopen_kms_log" && break
  kill -0 "$reopen_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$reopen_kms_log"; then
  cat "$reopen_kms_log" "$reopen_server_log"
  kill "$reopen_server_pid" "$reopen_kms_pid" 2>/dev/null || true
  fatal 'continuous_reopen_Rust_KMS_unavailable'
fi
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
     MELANIA_QEMU_CONTINUOUS_REOPEN_CLIENT=YES_QEMU_VM \
     WAYLAND_DISPLAY="$reopen_socket" \
  timeout --signal=TERM --kill-after=3s 72s \
  "$two_continuous_client" > "$reopen_client_log" 2>&1; then
  cat "$reopen_client_log" "$reopen_kms_log" "$reopen_server_log"
  kill "$reopen_server_pid" "$reopen_kms_pid" 2>/dev/null || true
  fatal 'continuous_real_close_reopen_client_failed'
fi
if ! wait "$reopen_kms_pid"; then
  cat "$reopen_kms_log" "$reopen_server_log"
  kill "$reopen_server_pid" 2>/dev/null || true
  fatal 'continuous_close_reopen_KMS_receiver_failed'
fi
if ! wait "$reopen_server_pid"; then
  cat "$reopen_server_log"
  fatal 'continuous_close_reopen_Smithay_failed'
fi
kill "$reopen_tail_pid" 2>/dev/null || true
wait "$reopen_tail_pid" 2>/dev/null || true
cat "$reopen_client_log" "$reopen_kms_log" "$reopen_server_log"
for index in $(seq 1 14); do
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$reopen_server_log" ||
    fatal "continuous_reopen_scheduler_$index_not_acked"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$reopen_kms_log" ||
    fatal "continuous_reopen_CRTC_$index_not_verified"
done
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLOSE_FRAME13_CALLBACK=true' "$reopen_server_log" ||
  fatal 'continuous_close_KMS_missing_survivor_callback'
grep -q '^MELANIA_NATIVE_CONTINUOUS_CLOSE_FRAME13_ACKED=true' "$reopen_client_log" ||
  fatal 'continuous_survivor_did_not_receive_callback'
grep -q '^MELANIA_NATIVE_CONTINUOUS_REOPEN_FRAME14_ACKED=true' "$reopen_client_log" ||
  fatal 'continuous_reopened_client_not_acknowledged'
grep -q '^MELANIA_NATIVE_CONTINUOUS_REOPEN_14_FRAMES_PASS=true' "$reopen_server_log" ||
  fatal 'continuous_Smithay_close_reopen_not_verified'
grep -q '^MELANIA_NATIVE_CONTINUOUS_REOPEN_14_FRAMES_PASS=true' "$reopen_client_log" ||
  fatal 'continuous_reopened_client_failed'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=14' "$reopen_kms_log" ||
  fatal 'continuous_KMS_14_frame_sequence_failed'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$reopen_kms_log" ||
  fatal 'continuous_close_reopen_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$reopen_kms_log" ||
  fatal 'reopen_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=14$' "$reopen_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_reopen_kms_log_14'
rm -f "$reopen_server_log" "$reopen_kms_log" "$reopen_client_log"
report 'MELANIA_QEMU_NATIVE_CONTINUOUS_REOPEN_14_FRAMES_PASS=true'

# Stage53: TWO distinct xdg_toplevels with different wl_shm dimensions
# (A 320x192, B 220x180) through generic owned import, retained scene,
# Rust continuous KMS ACK and a real QMP framebuffer pixel-boundary test.
dynamic_server_log="$(mktemp -t melania-dynamic-server-XXXXXX)"
dynamic_kms_log="$(mktemp -t melania-dynamic-kms-XXXXXX)"
dynamic_client_log="$(mktemp -t melania-dynamic-client-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
rm -f /run/melania-native-qemu/dynamic-pointer-frame13-acked
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_XDG_RESIZE=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_POINTER_PROOF=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 83s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$dynamic_server_log" 2>&1 &
dynamic_server_pid=$!
dynamic_socket=''
for attempt in $(seq 1 100); do
  dynamic_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$dynamic_server_log" | head -n 1)"
  [[ -n "$dynamic_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$dynamic_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$dynamic_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$dynamic_server_log"
  fatal 'dynamic_scene_real_Wayland_bridge_unavailable'
fi
tail -n +1 -f -s 0.05 "$dynamic_kms_log" > /dev/ttyS0 &
dynamic_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=13 \
MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_DYNAMIC=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_DYNAMIC_POINTER=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 75s \
  "$continuous_kms" < /dev/tty1 > "$dynamic_kms_log" 2>&1 &
dynamic_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$dynamic_kms_log" && break
  kill -0 "$dynamic_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$dynamic_kms_log"; then
  cat "$dynamic_kms_log" "$dynamic_server_log"
  kill "$dynamic_server_pid" "$dynamic_kms_pid" 2>/dev/null || true
  fatal 'dynamic_scene_real_KMS_receiver_unavailable'
fi
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
     MELANIA_QEMU_CONTINUOUS_DYNAMIC_CLIENT=YES_QEMU_VM \
     MELANIA_QEMU_XDG_RESIZE_CLIENT=YES_QEMU_VM \
     MELANIA_QEMU_DYNAMIC_POINTER_CLIENT=YES_QEMU_VM \
     WAYLAND_DISPLAY="$dynamic_socket" \
  timeout --signal=TERM --kill-after=3s 68s \
  "$two_continuous_client" > "$dynamic_client_log" 2>&1; then
  cat "$dynamic_client_log" "$dynamic_kms_log" "$dynamic_server_log"
  kill "$dynamic_server_pid" "$dynamic_kms_pid" 2>/dev/null || true
  fatal 'different_sized_real_Wayland_clients_failed'
fi
if ! wait "$dynamic_kms_pid"; then
  cat "$dynamic_kms_log" "$dynamic_server_log"
  kill "$dynamic_server_pid" 2>/dev/null || true
  fatal 'different_sized_real_KMS_presenter_failed'
fi
if ! wait "$dynamic_server_pid"; then
  cat "$dynamic_server_log"
  fatal 'different_sized_Smithay_compositor_failed'
fi
kill "$dynamic_tail_pid" 2>/dev/null || true
wait "$dynamic_tail_pid" 2>/dev/null || true
cat "$dynamic_client_log" "$dynamic_kms_log" "$dynamic_server_log"
grep -q '^MELANIA_NATIVE_CONTINUOUS_DYNAMIC_SIZES=320x192;220x180' "$dynamic_client_log" ||
  fatal 'dynamic_client_sizes_missing'
grep -q '^MELANIA_NATIVE_CONTINUOUS_DYNAMIC_SHRINK=400x240->320x192;280x200->220x180' "$dynamic_client_log" ||
  fatal 'dynamic_client_shrink_sequence_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_TWO_SIZES_12_KMS_FRAMES_PASS=true' "$dynamic_client_log" ||
  fatal 'dynamic_client_real_callbacks_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_PREMULTIPLIED_ARGB_CLIENT_PASS=true' "$dynamic_client_log" ||
  fatal 'dynamic_real_premultiplied_Wayland_ARGB_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_XDG_RESIZE_CONFIGURES_SENT=true' "$dynamic_server_log" ||
  fatal 'compositor_real_xdg_resize_configures_missing'
grep -q '^MELANIA_NATIVE_CLIENT_XDG_RESIZE_ACK_A=true' "$dynamic_client_log" ||
  fatal 'client_A_real_xdg_resize_ack_missing'
grep -q '^MELANIA_NATIVE_CLIENT_XDG_RESIZE_ACK_B=true' "$dynamic_client_log" ||
  fatal 'client_B_real_xdg_resize_ack_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_POINTER_CLIENT_STAYED_ALIVE=true' "$dynamic_client_log" ||
  fatal 'resized_wayland_clients_disconnected_before_real_pointer_KMS'
for index in $(seq 1 13); do
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$dynamic_server_log" ||
    fatal "dynamic_KMS_scheduler_ACK_$index_missing"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$dynamic_kms_log" ||
    fatal "dynamic_real_CRTC_frame_$index_missing"
done
grep -q '^MELANIA_NATIVE_CONTINUOUS_WAYLAND_KMS_FRAMES_PASS=13' "$dynamic_server_log" ||
  fatal 'dynamic_Smithay_thirteen_frame_KMS_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_POINTER_KMS13_ACKED=true' "$dynamic_server_log" ||
  fatal 'dynamic_pointer_geometry_or_real_KMS_ACK_missing'
grep -q '^MELANIA_NATIVE_DYNAMIC_POINTER_FRAME13_PASS=true' "$dynamic_server_log" ||
  fatal 'dynamic_pointer_compositor_only_redraw_missing'
grep -q '^MELANIA_RUST_CONTINUOUS_DYNAMIC_FRAME_VISIBLE=12' "$dynamic_kms_log" ||
  fatal 'dynamic_QMP_capture_frame_missing'
grep -q '^MELANIA_RUST_CONTINUOUS_DYNAMIC_POINTER_FRAME_VISIBLE=13' "$dynamic_kms_log" ||
  fatal 'resized_mouse_drag_never_reached_real_CRTC'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=13' "$dynamic_kms_log" ||
  fatal 'dynamic_KMS_thirteen_frames_not_presented'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$dynamic_kms_log" ||
  fatal 'dynamic_real_KMS_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$dynamic_kms_log" ||
  fatal 'dynamic_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=13$' "$dynamic_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_dynamic_kms_log_13'
rm -f "$dynamic_server_log" "$dynamic_kms_log" "$dynamic_client_log"
report 'MELANIA_QEMU_NATIVE_DYNAMIC_TWO_SIZES_PASS=true'
report 'MELANIA_QEMU_NATIVE_DYNAMIC_POINTER_KMS13_PASS=true'

# Stage81B: different test, same REAL Smithay -> owned wl_shm -> retained
# scene -> Rust continuous DRM/KMS CRTC ACK pipeline. The client changes A's
# xdg role at frames 3/5/7/9 (maximize/restore/fullscreen/restore) and must
# commit correctly-sized buffers while B remains a separate live toplevel.
# This proves CRTC frame acknowledgements, not yet role-specific QMP pixels.
managed_server_log="$(mktemp -t melania-managed-role-server-XXXXXX)"
managed_kms_log="$(mktemp -t melania-managed-role-kms-XXXXXX)"
managed_client_log="$(mktemp -t melania-managed-role-client-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_XDG=YES_QEMU_VM \
MELANIA_NATIVE_MANAGED_MINIMIZE_QMP=YES_QEMU_VM \
MELANIA_NATIVE_QEMU_FRAME_TARGET=14 \
  timeout --signal=TERM --kill-after=3s 103s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$managed_server_log" 2>&1 &
managed_server_pid=$!
managed_socket=''
for attempt in $(seq 1 100); do
  managed_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$managed_server_log" | head -n 1)"
  [[ -n "$managed_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$managed_server_pid" 2>/dev/null || break
  sleep .1
done
managed_control_socket="$(sed -n 's/^MELANIA_NATIVE_CONTROL_SOCKET_READY=//p' "$managed_server_log" | head -n 1)"
if [[ -z "$managed_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ||
      -z "$managed_control_socket" || ! -S "$managed_control_socket" ]]; then
  cat "$managed_server_log"
  fatal 'managed_role_live_Wayland_stream_unavailable'
fi
# Forward REAL KMS markers synchronously to serial while their CRTC
# framebuffer is still scanning out. A polling tail -f on this late TCG
# stage can miss the 2.5s hold; a FIFO tee also preserves the full kernel
# output for the independent guest ACK and original-route rollback checks.
# This never manufactures a marker or a QMP pixel.
managed_kms_forward_dir="$(mktemp -d -t melania-managed-serial-XXXXXX)"
managed_kms_fifo="$managed_kms_forward_dir/frames.fifo"
mkfifo -m 600 "$managed_kms_fifo"
tee "$managed_kms_log" < "$managed_kms_fifo" > /dev/ttyS0 &
managed_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=14 \
MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_MANAGED_ROLE_QMP=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 96s \
  "$continuous_kms" < /dev/tty1 > "$managed_kms_fifo" 2>&1 &
managed_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$managed_kms_log" && break
  kill -0 "$managed_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$managed_kms_log"; then
  cat "$managed_server_log" "$managed_kms_log"
  kill "$managed_server_pid" "$managed_kms_pid" 2>/dev/null || true
  fatal 'managed_role_KMS_worker_not_connected'
fi
if ! MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
       MELANIA_QEMU_MANAGED_ROLE_CLIENT=YES_QEMU_VM \
       MELANIA_QEMU_MANAGED_MINIMIZE_CLIENT=YES_QEMU_VM \
       MELANIA_CONTROL_SOCKET="$managed_control_socket" \
       WAYLAND_DISPLAY="$managed_socket" \
  timeout --signal=TERM --kill-after=3s 86s \
  "$two_continuous_client" > "$managed_client_log" 2>&1; then
  cat "$managed_client_log" "$managed_kms_log" "$managed_server_log"
  kill "$managed_server_pid" "$managed_kms_pid" 2>/dev/null || true
  fatal 'managed_role_real_Wayland_client_failed'
fi
if ! wait "$managed_kms_pid"; then
  cat "$managed_kms_log" "$managed_server_log"
  kill "$managed_server_pid" 2>/dev/null || true
  fatal 'managed_role_KMS_CRTC_12_ACKs_failed'
fi
if ! wait "$managed_server_pid"; then
  cat "$managed_server_log"
  fatal 'managed_role_Smithay_live_stream_failed'
fi
# Confirm the live serial forwarder drained every kernel marker before
# cleaning the FIFO. Failure is a failed QMP proof, never a screenshot pass.
if ! wait "$managed_tail_pid"; then
  cat "$managed_kms_log" "$managed_server_log"
  fatal 'managed_role_serial_forwarder_failed'
fi
rm -f "$managed_kms_fifo"
rmdir "$managed_kms_forward_dir"
cat "$managed_client_log" "$managed_kms_log" "$managed_server_log"
for index in 3 5 7 9 13 14; do
  grep -q "^MELANIA_RUST_CONTINUOUS_MANAGED_ROLE_FRAME_VISIBLE=$index$" "$managed_kms_log" ||
    fatal "managed_role_real_CRTC_QMP_capture_marker_$index_missing"
done
for index in $(seq 1 12); do
  grep -q "^MELANIA_NATIVE_MANAGED_ROLE_KMS_CALLBACK=$index$" "$managed_client_log" ||
    fatal "managed_role_client_KMS_callback_$index_missing"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$managed_server_log" ||
    fatal "managed_role_retained_scene_CRTC_ACK_$index_missing"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$managed_kms_log" ||
    fatal "managed_role_real_DRM_CRTC_$index_missing"
done
for transition in '3 size=1280x800' '5 size=360x224' \
                  '7 size=1280x800' '9 size=360x224'; do
  grep -q "^MELANIA_NATIVE_MANAGED_ROLE_CLIENT_ACK=$transition$" "$managed_client_log" ||
    fatal "managed_role_client_configure_ACK_missing:$transition"
done
for event in \
  'MELANIA_NATIVE_MANAGED_XDG_MAXIMIZED=true' \
  'MELANIA_NATIVE_MANAGED_XDG_MAXIMIZED=false' \
  'MELANIA_NATIVE_MANAGED_XDG_FULLSCREEN=true' \
  'MELANIA_NATIVE_MANAGED_XDG_FULLSCREEN=false'; do
  grep -q "^$event$" "$managed_server_log" ||
    fatal "managed_role_Smithay_request_missing:$event"
done
grep -q '^MELANIA_NATIVE_MANAGED_ROLE_12_KMS_FRAMES_PASS=true' "$managed_client_log" ||
  fatal 'managed_role_client_did_not_complete_all_real_CRTC_ACKs'
grep -q '^MELANIA_NATIVE_CONTINUOUS_WAYLAND_KMS_FRAMES_PASS=14' "$managed_server_log" ||
  fatal 'managed_role_compositor_did_not_complete_fourteen_frames'
grep -q '^MELANIA_RUST_CONTINUOUS_FRAMES_PASS=14' "$managed_kms_log" ||
  fatal 'managed_role_KMS_did_not_complete_fourteen_frames'
for index in 13 14; do
  grep -q "^MELANIA_NATIVE_MANAGED_MINIMIZE_KMS_ACK=$index " "$managed_server_log" ||
    fatal "managed_role_compositor_minimize_restore_ACK_$index_missing"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$managed_kms_log" ||
    fatal "managed_role_CRTC_minimize_restore_ACK_$index_missing"
done
grep -q '^MELANIA_NATIVE_MANAGED_MINIMIZE_CLIENT_KMS13_PASS=true' "$managed_client_log" ||
  fatal 'client_did_not_observe_KMS_hidden_frame'
grep -q '^MELANIA_NATIVE_MANAGED_MINIMIZE_CLIENT_KMS14_PASS=true' "$managed_client_log" ||
  fatal 'client_did_not_observe_KMS_restored_frame'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$managed_kms_log" ||
  fatal 'managed_role_did_not_restore_original_CRTC'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$managed_kms_log" ||
  fatal 'managed_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=14$' "$managed_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_managed_kms_log_14'
rm -f "$managed_server_log" "$managed_kms_log" "$managed_client_log"
report 'MELANIA_QEMU_MANAGED_XDG_12_REAL_KMS_ACKS_PASS=true'
report 'MELANIA_QEMU_MANAGED_MINIMIZE_RESTORE_14_KMS_ACKS_PASS=true'

# Stage82D: two genuine Wayland roles share one Rust KMS stream.
# The xdg toplevel sends odd frames; bottom Top-layer panel sends evens.
layer_client=/mnt/melania-native/melania-layer-panel-client
[[ -x "$layer_client" ]] || fatal 'real_layer_panel_client_missing'
layer_server_log="$(mktemp -t melania-real-layer-server-XXXXXX)"
layer_client_log="$(mktemp -t melania-real-layer-client-XXXXXX)"
layer_kms_log="$(mktemp -t melania-real-layer-kms-XXXXXX)"
rm -f /run/melania-native-qemu/continuous-frame-stream.sock
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_NATIVE_DYNAMIC_SCENE=YES_QEMU_VM \
MELANIA_NATIVE_LAYER_PIXELS=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 78s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$layer_server_log" 2>&1 &
layer_server_pid=$!
layer_socket=''
for attempt in $(seq 1 100); do
  layer_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$layer_server_log" | head -n 1)"
  [[ -n "$layer_socket" && -S /run/melania-native-qemu/continuous-frame-stream.sock ]] && break
  kill -0 "$layer_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$layer_socket" || ! -S /run/melania-native-qemu/continuous-frame-stream.sock ]]; then
  cat "$layer_server_log"
  fatal 'real_layer_wayland_socket_missing'
fi
# The QMP host monitor must observe the framebuffer BEFORE CRTC restore.
# tail -f may drop the final marker when its polling/flush loses the race
# against the 2.5-second KMS scanout hold. A named-pipe tee forwards each
# actual Rust presenter log write directly to the guest serial port while
# preserving a complete file for kernel route and rollback verification.
# This NEVER synthesizes a frame-12 marker or weakens QMP pixel assertions.
layer_kms_forward_dir="$(mktemp -d -t melania-layer-serial-XXXXXX)"
layer_kms_fifo="$layer_kms_forward_dir/frames.fifo"
mkfifo -m 600 "$layer_kms_fifo"
tee "$layer_kms_log" < "$layer_kms_fifo" > /dev/ttyS0 &
layer_tail_pid=$!
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS=YES_QEMU_VM \
MELANIA_QEMU_REAL_LAYER_PANEL=YES_QEMU_VM \
  timeout --signal=TERM --kill-after=3s 72s \
  "$continuous_kms" < /dev/tty1 > "$layer_kms_fifo" 2>&1 &
layer_kms_pid=$!
for attempt in $(seq 1 100); do
  grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$layer_kms_log" && break
  kill -0 "$layer_kms_pid" 2>/dev/null || break
  sleep .1
done
if ! grep -q '^MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true' "$layer_kms_log"; then
  cat "$layer_server_log" "$layer_kms_log"
  kill "$layer_server_pid" "$layer_kms_pid" 2>/dev/null || true
  fatal 'real_layer_KMS_worker_missing'
fi
if ! MELANIA_QEMU_LAYER_PANEL_CLIENT=YES_QEMU_VM WAYLAND_DISPLAY="$layer_socket" \
  timeout --signal=TERM --kill-after=3s 66s "$layer_client" \
  > "$layer_client_log" 2>&1; then
  cat "$layer_client_log" "$layer_kms_log" "$layer_server_log"
  kill "$layer_server_pid" "$layer_kms_pid" 2>/dev/null || true
  fatal 'real_layer_client_failed'
fi
if ! wait "$layer_kms_pid"; then
  cat "$layer_kms_log" "$layer_server_log"
  kill "$layer_server_pid" 2>/dev/null || true
  fatal 'real_layer_CRTC_worker_failed'
fi
if ! wait "$layer_server_pid"; then
  cat "$layer_server_log"
  fatal 'real_layer_Smithay_failed'
fi
# Ensure all KMS markers have reached /dev/ttyS0 before cleanup.
# If the stream forwarder failed, QMP could not have observed live pixels.
if ! wait "$layer_tail_pid"; then
  cat "$layer_kms_log" "$layer_server_log"
  fatal 'real_layer_serial_forwarder_failed'
fi
rm -f "$layer_kms_fifo"
rmdir "$layer_kms_forward_dir"
cat "$layer_client_log" "$layer_kms_log" "$layer_server_log"
grep -q '^MELANIA_NATIVE_REAL_LAYER_AND_XDG_CONFIGURED=true' "$layer_client_log" ||
  fatal 'real_xdg_and_layer_roles_not_configured'
for index in $(seq 1 12); do
  role=xdg
  ((index%2==0)) && role=layer
  grep -q "^MELANIA_NATIVE_REAL_LAYER_KMS_CALLBACK=$index role=$role$" "$layer_client_log" ||
    fatal "real_layer_callback_$index_missing"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$layer_server_log" ||
    fatal "real_layer_Smithay_KMS_ack_$index_missing"
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$layer_kms_log" ||
    fatal "real_layer_CRTC_frame_$index_missing"
done
grep -q '^MELANIA_RUST_CONTINUOUS_LAYER_FRAME_VISIBLE=12' "$layer_kms_log" ||
  fatal 'real_layer_QMP_frame12_marker_absent'
grep -q '^MELANIA_NATIVE_LAYER_OWNED_SHM_QUEUED=1280x52 layer=Top' "$layer_server_log" ||
  fatal 'real_layer_owned_client_pixels_not_imported'
grep -q '^MELANIA_NATIVE_REAL_LAYER_12_KMS_FRAMES_PASS=true' "$layer_client_log" ||
  fatal 'real_layer_client_frames_incomplete'
grep -q '^MELANIA_RUST_KMS_RESTORE_VERIFIED=true' "$layer_kms_log" ||
  fatal 'real_layer_original_CRTC_not_restored'
grep -q '^MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' "$layer_kms_log" ||
  fatal 'real_layer_connector_route_not_restored'
grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12$' "$layer_kms_log" ||
  fatal 'kernel_scanout_route_not_verified_layer_kms_log_12'
rm -f "$layer_client_log" "$layer_kms_log" "$layer_server_log"
report 'MELANIA_QEMU_REAL_LAYER_SHELL_12_KMS_PASS=true'

# Run the additional GPU-client scene acceptance only AFTER all historical
# QMP tablet, keyboard, GTK, XDG and layer observers have finished. The
# earlier placement moved these stages past their bounded live-input
# deadlines and caused a false timeout in authenticated pointer resize.
# P0: NEW independent QEMU DRM session. The first of exactly 12 real
# framebuffer presentations must start with TWO distinct GPU-drawn DMA-BUFs
# from the same separate Wayland process; the final ten frames are genuine
# wl_shm client commits, each with its own real KMS ACK.
# Existing historical reject-without-fake-ACK case ABOVE stays unchanged.
# Collect a real inferior backtrace for the legacy GLES staging path when
# explicitly requested in a disposable QEMU guest. This does not alter the
# normal acceptance path or bypass any of its KMS/Wayland assertions.
gpu_client_command=("$continuous_server" --experimental-wayland-seat)
gpu_client_timeout=76
if [[ "${MELANIA_QEMU_CLIENT_GLES_GDB:-}" == YES_QEMU_VM ]]; then
  command -v gdb >/dev/null || fatal 'gpu_client_GDB_missing'
  gpu_client_command=(gdb --batch --return-child-result
    -ex 'set pagination off' -ex 'set confirm off'
    -ex 'set debuginfod enabled off'
    -ex 'run'
    -ex 'thread apply all bt full'
    --args "$continuous_server" --experimental-wayland-seat)
  gpu_client_timeout=120
fi
gpu_client_server_log="$(mktemp -t melania-gpu-client-kms-server-XXXXXX)"
gpu_client_client_log="$(mktemp -t melania-gpu-client-kms-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
  timeout --signal=TERM --kill-after=3s "${gpu_client_timeout}s" \
  "${gpu_client_command[@]}" < /dev/tty1 \
  > "$gpu_client_server_log" 2>&1 &
gpu_client_server_pid=$!
gpu_client_socket=''
for attempt in $(seq 1 100); do
  gpu_client_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$gpu_client_server_log" | head -n 1)"
  [[ -n "$gpu_client_socket" ]] && break
  kill -0 "$gpu_client_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$gpu_client_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' "$gpu_client_server_log"; then
  cat "$gpu_client_server_log"
  kill "$gpu_client_server_pid" 2>/dev/null || true
  fatal 'gpu_client_DRM_compositor_or_actual_EGL_import_global_missing'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  WAYLAND_DISPLAY="$gpu_client_socket" \
  timeout --signal=TERM --kill-after=3s 65s \
  "$continuous_client" > "$gpu_client_client_log" 2>&1; then
  # GDB needs to finish unwinding after the client sees a broken pipe.
  # The bounded debugger timeout still prevents indefinite CI hangs.
  if [[ "${MELANIA_QEMU_CLIENT_GLES_GDB:-}" == YES_QEMU_VM ]]; then
    wait "$gpu_client_server_pid" || true
  else
    kill "$gpu_client_server_pid" 2>/dev/null || true
  fi
  cat "$gpu_client_server_log" "$gpu_client_client_log"
  fatal 'gpu_client_real_separate_Wayland_process_failed'
fi
if ! wait "$gpu_client_server_pid"; then
  cat "$gpu_client_server_log" "$gpu_client_client_log"
  fatal 'gpu_client_full_KMS_lifecycle_or_real_CRTC_restore_failed'
fi
for marker in \
  'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GLES_COMPOSITED=360x224' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=360x224' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_FRAME2_PIXELS_READBACK=360x224' \
  'MELANIA_RUST_GPU_CLIENT_FRAME1_PIXELS_IN_DRM=true' \
  'MELANIA_RUST_GPU_CLIENT_FRAME2_PIXELS_IN_DRM=true' \
  'MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=1' \
  'MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=2' \
  'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=1' \
  'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=2' \
  'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' \
  'MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true'; do
  if ! grep -Fqx "$marker" "$gpu_client_server_log"; then
    # Preserve the actual compositor/client trace for a missing acceptance marker.
    # The check remains fail-closed; diagnostics never substitute for KMS ACKs.
    cat "$gpu_client_server_log" "$gpu_client_client_log"
    fatal "gpu_client_real_egl_to_KMS_missing_$marker"
  fi
done
if [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=complete' "$gpu_client_server_log" || true)" != 2 ]] ||
   [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_GLES_COMPOSITED=360x224' "$gpu_client_server_log" || true)" != 2 ]]; then
  cat "$gpu_client_server_log"
  fatal 'gpu_client_missing_two_completed_GLES_compositions'
fi
if [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_GLES_ALPHA_DRAW=complete' "$gpu_client_server_log" || true)" != 1 ]] ||
   [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_GLES_OPAQUE_BLIT=complete' "$gpu_client_server_log" || true)" != 1 ]]; then
  cat "$gpu_client_server_log"
  fatal 'gpu_client_missing_real_alpha_draw_and_opaque_GPU_blit'
fi
if [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_SAMPLING_FENCE_READY=true' "$gpu_client_server_log" || true)" != 2 ]]; then
  cat "$gpu_client_server_log"
  fatal 'gpu_client_missing_two_sampling_fence_rechecks'
fi
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME1_KMS_ACKED=true' "$gpu_client_client_log" ||
  fatal 'gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame1_callback'
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME2_KMS_ACKED=true' "$gpu_client_client_log" ||
  fatal 'gpu_client_missing_real_Wayland_DMA_BUF_KMS_frame2_callback'
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true' "$gpu_client_client_log" ||
  fatal 'gpu_client_missing_real_XRGB_DMA_BUF_frame2_KMS_callback'
for index in $(seq 1 12); do
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$gpu_client_server_log" ||
    fatal "gpu_client_missing_actual_kernel_KMS_ACK_$index"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$gpu_client_server_log" ||
    fatal "gpu_client_missing_compositor_ACK_$index"
  grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$gpu_client_client_log" ||
    fatal "gpu_client_missing_real_client_release_or_callback_$index"
done
grep -Fqx 'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12' "$gpu_client_server_log" ||
  fatal 'gpu_client_in_process_KMS_worker_not_joined'
rm -f "$gpu_client_server_log" "$gpu_client_client_log"
report 'MELANIA_QEMU_EXTERNAL_CLIENT_GPU_DMA_BUF_TO_REAL_KMS_12_FRAMES_PASS=true'
# Real Wayland explicit-sync; skip only on genuine kernel capability absence.
if [[ "$explicit_sync_supported" == true ]]; then
explicit_gpu_server_log="$(mktemp -t melania-explicit-gpu-kms-server-XXXXXX)"
explicit_gpu_client_log="$(mktemp -t melania-explicit-gpu-kms-client-XXXXXX)"
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM \
MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
MELANIA_NATIVE_EXPLICIT_SYNC=YES_QEMU_VM \
MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_CONTINUOUS_FRAMES=12 \
  timeout --signal=TERM --kill-after=3s 76s \
  "$continuous_server" --experimental-wayland-seat < /dev/tty1 \
  > "$explicit_gpu_server_log" 2>&1 &
explicit_gpu_server_pid=$!
explicit_gpu_socket=''
for attempt in $(seq 1 100); do
  explicit_gpu_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$explicit_gpu_server_log" | head -n 1)"
  [[ -n "$explicit_gpu_socket" ]] && break
  kill -0 "$explicit_gpu_server_pid" 2>/dev/null || break
  sleep .1
done
if [[ -z "$explicit_gpu_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' "$explicit_gpu_server_log"; then
  cat "$explicit_gpu_server_log"
  kill "$explicit_gpu_server_pid" 2>/dev/null || true
  fatal 'explicit_gpu_DRM_compositor_or_actual_EGL_import_global_missing'
fi
if ! MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_QEMU_CLIENT_EXPLICIT_SYNC=YES_QEMU_VM \
  WAYLAND_DISPLAY="$explicit_gpu_socket" \
  timeout --signal=TERM --kill-after=3s 65s \
  "$continuous_client" > "$explicit_gpu_client_log" 2>&1; then
  cat "$explicit_gpu_server_log" "$explicit_gpu_client_log"
  kill "$explicit_gpu_server_pid" 2>/dev/null || true
  fatal 'explicit_gpu_real_separate_Wayland_process_failed'
fi
if ! wait "$explicit_gpu_server_pid"; then
  cat "$explicit_gpu_server_log" "$explicit_gpu_client_log"
  fatal 'explicit_gpu_full_KMS_lifecycle_or_real_CRTC_restore_failed'
fi
for marker in \
  'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=360x224' \
  'MELANIA_NATIVE_CLIENT_DMABUF_GPU_FRAME2_PIXELS_READBACK=360x224' \
  'MELANIA_RUST_GPU_CLIENT_FRAME1_PIXELS_IN_DRM=true' \
  'MELANIA_RUST_GPU_CLIENT_FRAME2_PIXELS_IN_DRM=true' \
  'MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=1' \
  'MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=2' \
  'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=1' \
  'MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED=2' \
  'MELANIA_RUST_KMS_RESTORE_VERIFIED=true' \
  'MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true' \
  'MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true' \
  'MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true'; do
  grep -Fqx "$marker" "$explicit_gpu_server_log" ||
    fatal "explicit_gpu_real_egl_to_KMS_missing_$marker"
done
if [[ "$(grep -Fxc 'MELANIA_NATIVE_CLIENT_DMABUF_SAMPLING_FENCE_READY=true' "$explicit_gpu_server_log" || true)" != 2 ]]; then
  cat "$explicit_gpu_server_log"
  fatal 'explicit_gpu_missing_two_sampling_fence_rechecks'
fi
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME1_KMS_ACKED=true' "$explicit_gpu_client_log" ||
  fatal 'explicit_gpu_missing_real_Wayland_DMA_BUF_KMS_frame1_callback'
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME2_KMS_ACKED=true' "$explicit_gpu_client_log" ||
  fatal 'explicit_gpu_missing_real_Wayland_DMA_BUF_KMS_frame2_callback'
grep -Fqx 'MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true' "$explicit_gpu_client_log" ||
  fatal 'explicit_gpu_missing_real_XRGB_DMA_BUF_frame2_KMS_callback'
for index in $(seq 1 12); do
  grep -q "^MELANIA_RUST_CONTINUOUS_FRAME_ACKED=$index " "$explicit_gpu_server_log" ||
    fatal "explicit_gpu_missing_actual_kernel_KMS_ACK_$index"
  grep -q "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$index " "$explicit_gpu_server_log" ||
    fatal "explicit_gpu_missing_compositor_ACK_$index"
  grep -Fqx "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$index" "$explicit_gpu_client_log" ||
    fatal "explicit_gpu_missing_real_client_release_or_callback_$index"
done
grep -Fqx 'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12' "$explicit_gpu_server_log" ||
  fatal 'explicit_gpu_in_process_KMS_worker_not_joined'
grep -Fqx 'MELANIA_NATIVE_WAYLAND_EXPLICIT_SYNC_GLOBAL_READY=true' "$explicit_gpu_server_log" ||
  fatal 'explicit_sync_global_missing'
for index in 1 2; do
  grep -Fqx "MELANIA_QEMU_EXPLICIT_ACQUIRE_BLOCKED=$index" "$explicit_gpu_client_log" ||
    fatal "explicit_acquire_not_blocked_$index"
  grep -Fqx "MELANIA_NATIVE_WAYLAND_EXPLICIT_RELEASE_ACK=$index" "$explicit_gpu_server_log" ||
    fatal "explicit_release_missing_kernel_ack_$index"
  grep -Fqx "MELANIA_QEMU_EXPLICIT_RELEASE_VERIFIED=$index" "$explicit_gpu_client_log" ||
    fatal "explicit_client_release_timeline_not_verified_$index"
  # Export only exact validated receipts, never a generic success inferred
  # from a successful VM shutdown.
  report "MELANIA_QEMU_EXPLICIT_WIRE_FRAME_VERIFIED=$index"
done
[[ "$(grep -Fxc 'MELANIA_NATIVE_WAYLAND_EXPLICIT_ACQUIRE_VERIFIED=true' "$explicit_gpu_server_log" || true)" == 2 ]] ||
  fatal 'explicit_acquire_timeline_not_verified_twice'
rm -f "$explicit_gpu_server_log" "$explicit_gpu_client_log"
report 'MELANIA_QEMU_REAL_WAYLAND_EXPLICIT_SYNC_TWO_GPU_FRAMES_PASS=true'
else
  report 'MELANIA_QEMU_WAYLAND_EXPLICIT_SYNC_UNSUPPORTED=true'
fi
report 'MELANIA_NATIVE_SESSION_READY=false'


run_direct_gpu_probe



run_retained_gpu_probe
run_persistent_direct_gpu_probe
run_mixed_retained_gpu_probe


# P0 text-input-v3 + input-method-v2: TWO real client processes,
# kernel PID-gated privileged Wayland global, UTF-8 commit to an XDG editor.
# This is protocol acceptance only; NO KMS IME candidate popup is advertised.
ime_probe=/mnt/melania-native/melania-ime-roundtrip
[[ -x "$ime_probe" ]] || fatal 'real_separate_process_IME_probe_missing'
ime_target=/run/melania-native-qemu/ime-socket-name
rm -f "$ime_target"
ime_server_log="$(mktemp -t melania-ime-server-XXXXXX)"
ime_client_log="$(mktemp -t melania-ime-client-XXXXXX)"
ime_editor_log="$(mktemp -t melania-ime-editor-XXXXXX)"
ime_intruder_log="$(mktemp -t melania-ime-intruder-XXXXXX)"
# The background process' actual kernel PID, not the PID of 'timeout',
# must be used for the Wayland SO_PEERCRED access-control decision.
MELANIA_QEMU_IME_ROUNDTRIP=YES_QEMU_VM \
  "$ime_probe" ime "$ime_target" > "$ime_client_log" 2>&1 &
ime_client_pid=$!
MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
MELANIA_NATIVE_TEXT_INPUT_IME=YES_QEMU_VM \
MELANIA_NATIVE_TRUSTED_IME_PID="$ime_client_pid" \
  timeout --signal=TERM --kill-after=3s 120s \
  "$binary" --experimental-wayland-seat < /dev/tty1 \
  > "$ime_server_log" 2>&1 &
ime_server_pid=$!
ime_socket=''
for attempt in $(seq 1 300); do
  ime_socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$ime_server_log" | head -n 1)"
  [[ -n "$ime_socket" ]] && break
  kill -0 "$ime_server_pid" 2>/dev/null || break
  sleep .05
done
if [[ -z "$ime_socket" ]] ||
   ! grep -Fqx 'MELANIA_NATIVE_QEMU_TEXT_INPUT_V3_AND_PID_GATED_IME_READY=true' "$ime_server_log"; then
  cat "$ime_server_log" "$ime_client_log"
  kill "$ime_server_pid" "$ime_client_pid" 2>/dev/null || true
  fatal 'real_IME_manager_pair_or_kernel_PIDs_not_initialized'
fi
# The IME has already been forked; permit its OWN socket connection only
# after the server has advertised its actual Wayland socket name.
(umask 077; printf '%s\n' "$ime_socket" > "$ime_target.pending"; mv -f "$ime_target.pending" "$ime_target")
for attempt in $(seq 1 700); do
  grep -Fqx 'MELANIA_QEMU_TRUSTED_IME_MANAGER_BOUND=true' "$ime_client_log" && break
  kill -0 "$ime_client_pid" 2>/dev/null || break
  sleep .05
done
if ! grep -Fqx 'MELANIA_QEMU_TRUSTED_IME_MANAGER_BOUND=true' "$ime_client_log"; then
  # Preserve actual guest process diagnostics: a missing marker alone
  # cannot distinguish an early exit, socket failure or bind denial.
  report "MELANIA_QEMU_IME_DIAGNOSTIC_EXPECTED_PID=$ime_client_pid"
  report "MELANIA_QEMU_IME_DIAGNOSTIC_SERVER_PID=$ime_server_pid"
  if kill -0 "$ime_client_pid" 2>/dev/null; then
    report 'MELANIA_QEMU_IME_DIAGNOSTIC_CLIENT_ALIVE=true'
  else
    report 'MELANIA_QEMU_IME_DIAGNOSTIC_CLIENT_ALIVE=false'
  fi
  if kill -0 "$ime_server_pid" 2>/dev/null; then
    report 'MELANIA_QEMU_IME_DIAGNOSTIC_SERVER_ALIVE=true'
  else
    report 'MELANIA_QEMU_IME_DIAGNOSTIC_SERVER_ALIVE=false'
  fi
  report 'MELANIA_QEMU_IME_DIAGNOSTIC_CLIENT_LOG_BEGIN=true'
  cat "$ime_client_log"
  report 'MELANIA_QEMU_IME_DIAGNOSTIC_CLIENT_LOG_END=true'
  report 'MELANIA_QEMU_IME_DIAGNOSTIC_SERVER_LOG_BEGIN=true'
  # A client may have connected at the Unix layer without ever being
  # accepted by the Smithay event loop. Preserve actual kernel PID proof
  # from SO_PEERCRED; never fabricate a successful Wayland registry bind.
  grep -F 'MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_KERNEL_PID=' "$ime_server_log" || true
  grep -F 'MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_TRUSTED_PID=' "$ime_server_log" || true
  cat "$ime_server_log"
  report 'MELANIA_QEMU_IME_DIAGNOSTIC_SERVER_LOG_END=true'
  kill "$ime_server_pid" "$ime_client_pid" 2>/dev/null || true
  fatal 'real_IME_kernel_PID_global_denied_to_trusted_process'
fi
# The trusted IME must be the kernel-authenticated peer of the real
# accepted Wayland socket. A connected but unaccepted client or a different
# PID must never count as a valid privileged manager binding.
grep -Fqx "MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_KERNEL_PID=$ime_client_pid" "$ime_server_log" ||
  fatal 'real_IME_manager_bound_without_kernel_authenticated_socket_peer'
grep -Fqx 'MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_TRUSTED_PID=true' "$ime_server_log" ||
  fatal 'real_IME_manager_bound_without_matching_trusted_kernel_PID'
# An unrelated PID must NOT even see the privileged manager global.
if ! MELANIA_QEMU_IME_ROUNDTRIP=YES_QEMU_VM WAYLAND_DISPLAY="$ime_socket" \
  timeout --signal=TERM --kill-after=2s 8s \
  "$ime_probe" intruder > "$ime_intruder_log" 2>&1; then
  cat "$ime_intruder_log" "$ime_server_log"
  kill "$ime_server_pid" "$ime_client_pid" 2>/dev/null || true
  fatal 'untrusted_client_gained_IM_protocol_global'
fi
grep -Fqx 'MELANIA_QEMU_UNTRUSTED_IME_GLOBAL_REJECTED=true' "$ime_intruder_log" ||
  fatal 'untrusted_client_global_filter_not_verified'
# This is a second actual Wayland connection. XDG wl_shm editor receives
# the IME's UTF-8 commit via text-input-v3 and *only* after proper focus.
if ! MELANIA_QEMU_IME_ROUNDTRIP=YES_QEMU_VM WAYLAND_DISPLAY="$ime_socket" \
  timeout --signal=TERM --kill-after=2s 45s \
  "$ime_probe" editor > "$ime_editor_log" 2>&1; then
  cat "$ime_editor_log" "$ime_client_log" "$ime_server_log"
  kill "$ime_server_pid" "$ime_client_pid" 2>/dev/null || true
  fatal 'real_IME_editor_cross_process_utf8_failed'
fi
if ! wait "$ime_client_pid"; then
  cat "$ime_client_log" "$ime_editor_log" "$ime_server_log"
  kill "$ime_server_pid" 2>/dev/null || true
  fatal 'real_IME_client_activated_but_no_true_text_input_commit'
fi
if ! wait "$ime_server_pid"; then
  cat "$ime_server_log"
  fatal 'real_IME_Rust_Smithay_seat_or_global_failed'
fi
# Server completion alone cannot prove the IME delivered text. This receipt
# means only that all three kernel-identified peer sockets disconnected.
grep -Fqx 'MELANIA_NATIVE_QEMU_IME_THREE_PEER_DISCONNECTS_VERIFIED=true' "$ime_server_log" || {
  cat "$ime_server_log"
  fatal 'real_IME_three_authenticated_socket_lifecycles_not_verified'
}
for marker in \
  'MELANIA_QEMU_TRUSTED_IME_MANAGER_BOUND=true' \
  'MELANIA_QEMU_REAL_IME_ACTIVATED=true' \
  'MELANIA_QEMU_REAL_IME_SURROUNDING_TEXT_RECEIVED=true' \
  'MELANIA_QEMU_REAL_IME_UTF8_COMMIT_SENT=true' \
  'MELANIA_QEMU_REAL_IME_DEACTIVATED=true'; do
  grep -Fqx "$marker" "$ime_client_log" || fatal "IME_real_client_missing_$marker"
done
for marker in \
  'MELANIA_QEMU_REAL_TEXT_INPUT_ENTERED=true' \
  'MELANIA_QEMU_REAL_EDITOR_NO_PRIVILEGED_IME_GLOBAL=true' \
  'MELANIA_QEMU_REAL_EDITOR_IME_UTF8_ROUNDTRIP=true' \
  'MELANIA_QEMU_REAL_EDITOR_IME_PREEDIT_DELETE_ROUNDTRIP=true' \
  'MELANIA_QEMU_REAL_EDITOR_IME_ATOMIC_DONE=true'; do
  grep -Fqx "$marker" "$ime_editor_log" || fatal "IME_real_editor_missing_$marker"
done
grep -Fqx 'MELANIA_NATIVE_WAYLAND_RENDER_READY=false' "$ime_server_log" ||
  fatal 'IME_protocol_only_server_must_not_claim_rendering'
rm -f "$ime_target" "$ime_client_log" "$ime_editor_log" "$ime_intruder_log" "$ime_server_log"
report 'MELANIA_QEMU_REAL_IM_V2_TO_TI_V3_UTF8_WIRE_ROUNDTRIP_PASS=true'
report 'MELANIA_QEMU_REAL_IME_PREEDIT_AND_DELETE_WIRE_PASS=true'
report 'MELANIA_NATIVE_SESSION_READY=false'

report 'MELANIA_NATIVE_SESSION_READY=false'
report 'MELANIA_NATIVE_VISIBLE_SCANOUT=false'
report 'MELANIA_NATIVE_KMS_ROLLBACK_TESTED=false'
