#!/bin/bash
# Non-root witness only; no compositor or fake login.
set -Eeuo pipefail
export PATH=/usr/bin:/bin
[[ "$#" == 1 && "$1" == native && "$(id -un)" == melania-vm-user &&
   -f /run/melania-stock-discovery && "$(systemd-detect-virt)" =~ ^(kvm|qemu)$ &&
   "${XDG_SESSION_ID:-}" =~ ^[A-Za-z0-9]+$ ]] || exit 78
session="$XDG_SESSION_ID"
field() { loginctl show-session "$session" -p "$1" --value; }
vt="$(field VTNr)"
[[ "$(field User)" == "$EUID" && "$(field Name)" == melania-vm-user &&
   "$(field Service)" == lightdm && "$(field Type)" == wayland &&
   "$(field Seat)" == seat0 && "$(field Remote)" == no &&
   "$(field Class)" == user && "$(field Active)" == yes &&
   "$vt" =~ ^[1-9][0-9]*$ && "$(cat /sys/class/tty/tty0/active)" == "tty$vt" ]] ||
 { logger -t melania-stock-probe "SESSION_REJECTED $session"; exit 1; }
logger -t melania-stock-probe "MANUAL_NATIVE_ENTRY $session $vt"
sleep 8
