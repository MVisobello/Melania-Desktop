#!/usr/bin/env bash
# Builds read-only media for the disposable Mint VM. Never installs on the host.
set -euo pipefail
[[ $# == 4 ]] || { echo "usage: $0 PACKAGE.deb EXPECTED_SHA256 EXACT_COMMIT OUTPUT.iso" >&2; exit 64; }
pkg=$(realpath -e -- "$1")
digest=$2
revision=$3
output=$(realpath -m -- "$4")
[[ -f "$pkg" && "$digest" =~ ^[0-9a-f]{64}$ && "$revision" =~ ^[0-9a-f]{40}$ && ! -e "$output" ]] || exit 65
[[ $(sha256sum -- "$pkg" | cut -d' ' -f1) == "$digest" ]] || { echo 'package checksum mismatch' >&2; exit 65; }
arch=$(dpkg-deb -f "$pkg" Architecture)
name=$(dpkg-deb -f "$pkg" Package)
version=$(dpkg-deb -f "$pkg" Version)
[[ "$arch" == amd64 && "$name" == melania-native-diagnostic && -n "$version" ]] || exit 65
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/extracted" "$stage/media"
dpkg-deb -x "$pkg" "$stage/extracted"
embedded="$stage/extracted/usr/lib/melania-native-diagnostic/COMMIT"
[[ -f "$embedded" && ! -L "$embedded" ]] || { echo 'package revision marker missing' >&2; exit 65; }
cmp -s "$embedded" <(printf '%s\n' "$revision") || { echo 'package embedded revision does not match' >&2; exit 65; }
rm -rf -- "$stage/extracted"
stage_media="$stage/media"
install -m 0444 -- "$pkg" "$stage_media/melania.deb"
printf '%s  melania.deb\n' "$digest" > "$stage_media/SHA256SUMS"
printf 'package=%s\narchitecture=%s\nversion=%s\nsource_revision=%s\n' "$name" "$arch" "$version" "$revision" > "$stage_media/IDENTITY"
printf '%s\n' MELANIA_MINT_ZENA_DISPOSABLE_VM_ONLY > "$stage_media/TEST_SCOPE"
if command -v xorriso >/dev/null; then
 xorriso -as mkisofs -quiet -V MELANIA_QA -J -R -o "$output" "$stage_media"
else
 genisoimage -quiet -V MELANIA_QA -J -R -o "$output" "$stage_media"
fi
sha256sum -- "$output"
