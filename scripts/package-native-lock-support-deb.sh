#!/usr/bin/env bash
# Build the opt-in native lock support package; never install it.
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "Usage: $0 DEBIAN_VERSION OUTPUT_DIRECTORY" >&2
    exit 2
fi
version=$1
dpkg --validate-version "$version"
arch=$(dpkg --print-architecture)
out=$(realpath -e -- "$2")
test -d "$out"
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
name=melania-native-lock-support
stage=$(mktemp -d)
output=
cleanup() {
    rm -rf -- "$stage"
    if [[ -n $output ]]; then rm -f -- "$output"; fi
}
trap cleanup EXIT
umask 022

dist="$stage/dist"
install -d -m 0755 "$dist/DEBIAN" "$dist/etc/pam.d" "$dist/usr/libexec/melania" "$stage/debian"
install -m 0644 "$root/melania-native/auth/melania-native-lock.pam" "$dist/etc/pam.d/melania-native-lock"
binary="$dist/usr/libexec/melania/pam-verifier"
diagnostics=()
if [[ "${MELANIA_QEMU_PAM_CONTROL_DIAGNOSTICS:-}" == YES_DISPOSABLE_QEMU ]]; then
    [[ "$version" == 0.1~vm2 ]] || exit 2
    diagnostics=(-DMELANIA_PAM_FIXTURE_DIAGNOSTICS)
fi
cc -std=c11 -O2 -Wall -Wextra -Werror -fstack-protector-strong -fPIE -pie \
    -Wl,-z,relro,-z,now "${diagnostics[@]}" "$root/melania-native/auth/pam-verifier.c" -lpam -o "$binary"
chmod 0755 "$binary"

cat > "$stage/debian/control" <<EOF
Source: $name
Maintainer: Melania Desktop maintainers <maintainers@melania.invalid>

Package: $name
Architecture: any
Description: Optional Melania native lock support
EOF
shlib=$(cd "$stage" && dpkg-shlibdeps -O -e"$binary")
deps=${shlib#shlibs:Depends=}
test -n "$deps"
test "$deps" != "$shlib"

cat > "$dist/DEBIAN/control" <<EOF
Package: $name
Version: $version
Architecture: $arch
Section: x11
Priority: optional
Maintainer: Melania Desktop maintainers <maintainers@melania.invalid>
Depends: $deps, libpam-runtime
Description: Optional, inactive authentication support for the Melania native compositor
 Builds the unprivileged native lock verifier and its dedicated PAM policy.
 Does not add a login session, start a service, or enable native locking.
EOF
printf '/etc/pam.d/melania-native-lock\n' > "$dist/DEBIAN/conffiles"
output=$(mktemp --tmpdir="$out" ".${name}.XXXXXXXX")
dpkg-deb --root-owner-group --build "$dist" "$output"
chmod 0644 "$output"
mv -T -- "$output" "$out/${name}_${version}_${arch}.deb"
output=
