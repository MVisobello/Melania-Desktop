#!/usr/bin/env bash
# Isolated test harness. Does not select or register a Melania session.
set -euo pipefail
export LC_ALL=C
source_revision=a9473b09e2d1c9092114c7bb60cd0c5c83a1e927
native_sha=36677642a01c1f22ad026317c66080a045bb3241e886c976ce593ef631873e2f
fallback_sha=4ed0752a1127d2ec73666a8e8523bdad139ffc4a7f1808c8a4dcbac333839818
fail() { printf '%s\n' "$*" >&2; exit 64; }
test "$#" = 2 || fail "Usage: $0 --plan|--install /mounted/validation-media"
mode="$1"
case "$mode" in --plan|--install) ;; *) fail "Unknown mode";; esac
[[ "$(id -u)" = 0 ]] || fail "Must be run inside the disposable VM as root"
[[ "$(systemd-detect-virt --vm)" =~ ^(qemu|kvm)$ ]] || fail "Not a QEMU/KVM guest"
[[ "$(uname -m)" = x86_64 ]] || fail "Unexpected architecture"
grep -qx 'ID=linuxmint' /etc/os-release || fail "Not Linux Mint"
grep -Eq '^VERSION_ID="?22\.3"?$' /etc/os-release || fail "Not Mint 22.3"
grep -qx minttest /etc/hostname || fail "Not the named disposable Mint guest"
getent passwd mintqa | grep -Eq '^mintqa:[^:]*:[0-9]+:[0-9]+:[^:]*:/home/mintqa:' || fail "Missing disposable login"
[[ "$(readlink -f /etc/systemd/system/display-manager.service)" = */lightdm.service ]] || fail "Stock LightDM is not selected"
media="$(realpath -e -- "$2")"
[[ "$(findmnt -rn -o FSTYPE --mountpoint "$media")" = iso9660 ]] || fail "Use the mounted ISO, not a local directory"
[[ ",$(findmnt -rn -o OPTIONS --mountpoint "$media")," = *,ro,* ]] || fail "Validation medium is not read-only"
[[ -f "$media/SOURCE-COMMIT" && "$(cat "$media/SOURCE-COMMIT")" = "$source_revision" ]] || fail "Incorrect source commit"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
chmod 0755 "$work" # _apt must be able to read the checked local archives.
stage() {
  local label="$1" package="$2" digest="$3"
  test -f "$media/$label.deb" && test ! -L "$media/$label.deb" || fail "Missing archive: $label"
  install -m 0644 "$media/$label.deb" "$work/$label.deb"
  printf '%s  %s\n' "$digest" "$work/$label.deb" | sha256sum -c
  [[ "$(dpkg-deb -f "$work/$label.deb" Package)" = "$package" ]] || fail "Unexpected package: $label"
  [[ "$(dpkg-deb -f "$work/$label.deb" Architecture)" = amd64 ]] || fail "Unexpected package architecture"
  if dpkg-query -W -f='${db:Status-Status}\n' "$package" 2>/dev/null | grep -qx installed; then
    fail "Package already installed: $package"
  fi
}
stage native melania-native-diagnostic "$native_sha"
stage fallback melania-desktop-preview "$fallback_sha"
snapshot_manager() {
  output="$1"
  {
    readlink -f /etc/systemd/system/display-manager.service
    for target in /etc/lightdm /etc/greetd /var/lib/AccountsService/users/mintqa /home/mintqa/.dmrc; do
      if [[ -d "$target" ]]; then
        find "$target" -xdev -type f -print0 | sort -z | xargs -0r sha256sum
        find "$target" -xdev -type l -printf '%p %l\n' | sort
      elif [[ -f "$target" ]]; then
        sha256sum "$target"
      else
        printf 'absent %s\n' "$target"
      fi
    done
  } > "$output"
}
snapshot_manager "$work/display-manager.before"
aptopts=(-o Acquire::AllowInsecureRepositories=false -o Acquire::AllowDowngradeToInsecureRepositories=false -o APT::Get::AllowUnauthenticated=false)
if [[ "$mode" = --install ]]; then
  apt-get "${aptopts[@]}" update
fi
apt-get "${aptopts[@]}" --simulate --no-remove --no-install-recommends install "$work/native.deb" "$work/fallback.deb" xauth xterm wayland-utils x11-utils | tee "$work/apt.plan"
if grep -Eq '^Remv\s|^Purg\s' "$work/apt.plan"; then fail "Dependency resolution attempted removal"; fi
[[ "$mode" = --install ]] || exit 0
DEBIAN_FRONTEND=noninteractive apt-get "${aptopts[@]}" -y --no-remove --no-install-recommends install "$work/native.deb" "$work/fallback.deb" xauth xterm wayland-utils x11-utils
for item in native:melania-native-diagnostic fallback:melania-desktop-preview; do
  label="${item%%:*}"
  package="${item#*:}"
  test "$(dpkg-query -W -f='${db:Status-Status}' "$package")" = installed
  test "$(dpkg-query -W -f='${Version}' "$package")" = "$(dpkg-deb -f "$work/$label.deb" Version)"
  test "$(cat "/usr/lib/$package/COMMIT")" = "$source_revision"
done
test -x /usr/bin/labwc
snapshot_manager "$work/display-manager.after"
cmp "$work/display-manager.before" "$work/display-manager.after"
printf '%s\n' MELANIA_MINT_PINNED_PACKAGES_INSTALLED_WITH_DEFAULT_UNCHANGED=true
