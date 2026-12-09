#!/usr/bin/env bash
# Resolve a deliberately created read-only probe ref to one existing lane.
set -euo pipefail
# The translated-preview integration PR predates the full hex-suffix
# convention. Route only its exact existing ref to the dedicated real probe.
if [[ "$#" == 1 && "$1" == probe/native/translated-preview-main/1604 ]]; then
  printf '%s\n' translated-preview-revert
  exit 0
fi
[[ "$#" == 1 && "$1" =~ ^probe/native/([a-z0-9-]+)/([a-f0-9]{7,40})$ ]] || exit 78
mode="${BASH_REMATCH[1]}"
case "$mode" in
  bound-absolute|dual-output|preview-hot-unplug|preview-survivor|preview-survivor-mixed|preview-rotate-removed|preview-survivor-left-150|native-xwayland-mixed|native-xwayland-multihead|gtk-display-secondary|gtk-display-keep-followup|gtk-display-half-turn-mixed-keep|gtk-display-portrait-keep|gtk-display-portrait-expiry|resource-windows)
    printf '%s\n' "$mode" ;;
  *) exit 78 ;;
esac
