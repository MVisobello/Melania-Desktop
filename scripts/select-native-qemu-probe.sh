#!/usr/bin/env bash
# Resolve a deliberately created read-only probe ref to one existing lane.
set -euo pipefail
[[ "$#" == 1 && "$1" =~ ^probe/native/([a-z0-9-]+)/([a-f0-9]{7,40})$ ]] || exit 78
mode="${BASH_REMATCH[1]}"
case "$mode" in
  shm-source-transform|shm-buffer-hints|dual-output|native-xwayland-mixed|native-xwayland-multihead|native-xwayland-clipboard|gtk-display-half-turn-mixed-keep|gtk-display-portrait-keep|gtk-display-portrait-expiry|resource-windows)
    printf '%s\n' "$mode" ;;
  *) exit 78 ;;
esac
