#!/usr/bin/env bash
# Build the same deterministic application workload for both compositors.
set -euo pipefail
[[ $# == 1 ]] || { echo "usage: $0 OUTPUT" >&2; exit 2; }
src="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
out="$(realpath -m "$1")"
[[ ! -e "$out" ]] || { echo "refuse to overwrite workload binary" >&2; exit 2; }
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
xml="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
test -f "$xml"
wayland-scanner client-header "$xml" "$tmp/xdg-shell-client-protocol.h"
wayland-scanner private-code "$xml" "$tmp/xdg-shell-protocol.c"
cc -std=c11 -O2 -Wall -Wextra -Werror -fPIE -pie -Wl,-z,relro,-z,now \
    $(pkg-config --cflags wayland-client) -I"$tmp" "$src/native-physical-workload.c" \
    "$tmp/xdg-shell-protocol.c" $(pkg-config --libs wayland-client) -o "$tmp/workload"
mkdir -p "$(dirname "$out")"
install -m 0755 "$tmp/workload" "$out"
# Usage rejection exercises startup without a compositor or package permit.
status=0
"$out" >/dev/null 2>&1 || status=$?
test "$status" = 2
