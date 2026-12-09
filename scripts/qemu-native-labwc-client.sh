#!/usr/bin/env bash
# Run only as the Labwc child of the bounded display-manager fixture.
set -Eeuo pipefail
umask 077
base=/run/melania-native-login
[[ "$EUID" != 0 && "$(id -un)" == melania-vm-user && -f "$base/DISPOSABLE" &&
   "${WAYLAND_DISPLAY:-}" =~ ^wayland-[0-9]+$ &&
   "${XDG_RUNTIME_DIR:-}" == "/run/user/$EUID" &&
   "${LABWC_PID:-}" =~ ^[0-9]+$ && "$(readlink "/proc/$LABWC_PID/exe")" == /usr/bin/labwc ]] || exit 78
info="$base/user/wayland-info"
timeout --signal=TERM --kill-after=2s 12s /usr/bin/wayland-info > "$info"
grep -Eq "^[[:space:]]*interface: 'wl_output'" "$info"
grep -Eq "^[[:space:]]*interface: 'zwlr_layer_shell_v1'" "$info"
printf '%s\n' "$WAYLAND_DISPLAY" > "$base/user/labwc-client.ok"
