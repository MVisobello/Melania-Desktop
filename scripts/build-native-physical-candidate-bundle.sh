#!/usr/bin/env bash
# Build the isolated physical-candidate test bundle. Never install or register it.
set -Eeuo pipefail
export LC_ALL=C
unset MELANIA_QEMU_PAM_CONTROL_DIAGNOSTICS
[[ $# == 3 ]] || { echo "usage: $0 FULL_COMMIT GTK_LAYER_SHELL_LICENSE OUTPUT_DIRECTORY" >&2; exit 2; }
commit="$1"
[[ "$commit" =~ ^[0-9a-f]{40}$ && "$(git rev-parse HEAD)" == "$commit" ]]
[[ "$(dpkg --print-architecture)" == amd64 ]]
license="$(realpath -e "$2")"
out="$(realpath -m "$3")"
[[ ! -e "$out" ]] || { echo "refuse to overwrite candidate bundle" >&2; exit 2; }
source="$(pwd -P)"
version="0.1~vm2+g${commit}+physical1"
dpkg --validate-version "$version"
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/final" "$stage/native-deps/debian" "$stage/shell-deps/debian"
native="$source/target/debug/melania-native"
shellsource="$source/target/debug"
[[ -x "$native" && -r "$license" ]]
for name in melania-panel melania-desktop-surface melania-settings; do
    [[ -x "$shellsource/$name" ]]
done
[[ -f "$shellsource/melania-gtk4-layer-shell.so.0" ]]
# Separate copies stripped of debug data only; the checkout binaries and
# ordinary VM package are not changed by candidate packaging.
install -m 0755 "$native" "$stage/melania-native"
strip --strip-debug "$stage/melania-native"
function control_for() {
    local dir="$1" package="$2"
    cat > "$dir/debian/control" <<CONTROL
Source: $package
Maintainer: Melania Desktop maintainers <maintainers@melania.invalid>

Package: $package
Architecture: any
Description: Isolated physical validation candidate
CONTROL
}
control_for "$stage/native-deps" melania-native-diagnostic
native_deps="$(cd "$stage/native-deps" && dpkg-shlibdeps -O -e"$stage/melania-native")"
[[ "$native_deps" == shlibs:Depends=* ]]
python3 scripts/package-native-diagnostic-deb.py --binary "$stage/melania-native" \
    --commit "$commit" --version "$version" --output "$stage/final" \
    --native-portals-config integration/melania-native-portals.conf \
    --staged-xwayland-validation --physical-candidate-validation \
    --physical-shlib-depends "${native_deps#shlibs:Depends=}"

# Package exactly the real GTK shell paths consumed by the installed
# compositor, with the same staged private library and exact candidate
# version. Resolve real shared library dependencies, including the
# private name via an explicit local shlibs entry (not an ignored error).
pkg="$stage/shell"
root="$pkg/usr/lib/melania-desktop-preview"
bin="$root/target/debug"
lib="$root/target/melania-labwc-session/lib"
docs="$pkg/usr/share/doc/melania-packaged-preview-fixture"
install -d -m 0755 "$pkg/DEBIAN" "$bin" "$lib" "$docs"
for name in melania-panel melania-desktop-surface melania-settings; do
    install -m 0755 "$shellsource/$name" "$bin/$name"
    strip --strip-debug "$bin/$name"
done
install -m 0644 "$shellsource/melania-gtk4-layer-shell.so.0" "$lib/libgtk4-layer-shell.so.0"
strip --strip-debug "$lib/libgtk4-layer-shell.so.0"
install -m 0644 "$license" "$docs/gtk4-layer-shell.LICENSE"
install -m 0644 scripts/stage-native-gtk-layer-shell.py "$docs/stage-native-gtk-layer-shell.py"
printf '%s\n' 'Private GTK4 layer-shell v1.1.1, upstream commit 4867d7b85cdf1e829fc1fd6f1d5f04c42cc99389.' \
    'Local source transformation: stage-native-gtk-layer-shell.py; native display preview environment only.' > "$docs/gtk4-layer-shell-local-change.txt"
printf '%s\n' "$commit" > "$root/COMMIT"
control_for "$stage/shell-deps" melania-packaged-preview-fixture
printf 'libgtk4-layer-shell 0 melania-packaged-preview-fixture (= %s)\n' "$version" > "$stage/shell-deps/debian/shlibs.local"
shell_deps="$(cd "$stage/shell-deps" && dpkg-shlibdeps -O -l"$lib" -Ldebian/shlibs.local \
    -xmelania-packaged-preview-fixture -e"$bin/melania-panel" -e"$bin/melania-desktop-surface" \
    -e"$bin/melania-settings" -e"$lib/libgtk4-layer-shell.so.0")"
[[ "$shell_deps" == shlibs:Depends=* ]]
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: melania-packaged-preview-fixture
Version: $version
Architecture: amd64
Maintainer: Melania Desktop
Depends: ${shell_deps#shlibs:Depends=}
Description: Private Melania physical-candidate managed shell
 Contains real panel, desktop, settings and private GTK layer-shell.
 Does not register a login session or start a service.
CONTROL
dpkg-deb --root-owner-group --build "$pkg" "$stage/final/melania-packaged-preview-fixture_${version}_amd64.deb"

# The physical PAM verifier is built without the disposable-QEMU
# diagnostics macro. Its own package only installs inactive PAM support.
env -u MELANIA_QEMU_PAM_CONTROL_DIAGNOSTICS bash scripts/package-native-lock-support-deb.sh "$version" "$stage/final"
python3 scripts/verify-native-physical-bundle.py --directory "$stage/final" --commit "$commit" --version "$version"
# The external workload and collectors are not installed into the session.
install -m 0755 reports/physical-workload/melania-physical-workload "$stage/final/melania-physical-workload"
for tool in native-physical-preflight.py native-session-measure.py native-session-compare.py native-physical-pacing.py native-physical-workload-metrics.py; do
    install -m 0644 "scripts/$tool" "$stage/final/$tool"
done
install -m 0644 docs/native-physical-candidate-test.md "$stage/final/PROCEDURA-COLLAUDO.md"
printf 'commit=%s\nversion=%s\narchitecture=amd64\nbuild_scope=physical-candidate-uninstalled\n' "$commit" "$version" > "$stage/final/BUILD"
(
    cd "$stage/final"
    sha256sum -- *.deb BUILD melania-physical-workload *.py PROCEDURA-COLLAUDO.md > SHA256SUMS
    sha256sum -c SHA256SUMS
)
mkdir -p "$(dirname "$out")"
mv -- "$stage/final" "$out"
printf 'MELANIA_PHYSICAL_CANDIDATE_BUNDLE_BUILT_NOT_INSTALLED=true\n'
