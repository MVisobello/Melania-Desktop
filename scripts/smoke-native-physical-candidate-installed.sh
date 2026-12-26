#!/usr/bin/env bash
# Install only in the ephemeral GitHub-hosted CI runner to verify actual
# dpkg package registration and negative admission. Never invoke on the
# user's machine; this is NOT a physical rendering test.
set -Eeuo pipefail
export LC_ALL=C
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_OS:-}" == Linux &&
   "${RUNNER_ENVIRONMENT:-}" == github-hosted && "$EUID" != 0 && $# == 2 ]] ||
    { echo "candidate install smoke requires a disposable hosted CI runner" >&2; exit 2; }
dir="$(realpath -e "$1")"
commit="$2"
[[ "$commit" =~ ^[0-9a-f]{40}$ && "$commit" == "${GITHUB_SHA:-}" ]]
version="0.1~vm2+g${commit}+physical1"
root=/usr/lib/melania-native-diagnostic
[[ ! -e "$root" && ! -L "$root" &&
   ! -e /usr/lib/melania-desktop-preview && ! -L /usr/lib/melania-desktop-preview &&
   ! -e /usr/libexec/melania/pam-verifier && ! -L /usr/libexec/melania/pam-verifier &&
   ! -e /etc/pam.d/melania-native-lock && ! -L /etc/pam.d/melania-native-lock &&
   ! -e /run/melania-native-physical-preview && ! -L /run/melania-native-physical-preview ]]
packages=(melania-native-diagnostic melania-native-lock-support melania-packaged-preview-fixture)
for name in "${packages[@]}"; do
    if dpkg-query -W "$name" >/dev/null 2>&1; then
        echo "candidate install smoke refuses preexisting package: $name" >&2
        exit 2
    fi
done
(cd "$dir" && sha256sum -c SHA256SUMS)
grep -Fxq "commit=$commit" "$dir/BUILD"
grep -Fxq "version=$version" "$dir/BUILD"
tmp="$(mktemp -d)"
installed=no
snapshot() {
    # Audit only display-manager session files and default pointers.
    # No account data, profiles, credentials or user files are read.
    for path in /usr/share/wayland-sessions /usr/share/xsessions \
                /etc/X11/default-display-manager /etc/systemd/system/display-manager.service; do
        if [[ -L "$path" ]]; then printf '%s -> %s\n' "$path" "$(readlink "$path")"
        elif [[ -d "$path" ]]; then
            printf 'directory %s\n' "$path"
            find "$path" -maxdepth 1 -type f -print0 | sort -z | xargs -0 -r sha256sum
            find "$path" -maxdepth 1 -type l -printf '%p -> %l\n' | sort
        elif [[ -f "$path" ]]; then sha256sum "$path"
        else printf 'absent %s\n' "$path"; fi
    done
}
cleanup() {
    status=$?
    if [[ "$installed" == yes ]]; then
        # Remove only the three packages this smoke installed on the
        # disposable runner. Do not autoremove or alter display managers.
        sudo env DEBIAN_FRONTEND=noninteractive apt-get -y purge "${packages[@]}" >/dev/null || status=1
        snapshot > "$tmp/after-cleanup"
        cmp "$tmp/before" "$tmp/after-cleanup" || status=1
    fi
    rm -rf -- "$tmp"
    exit "$status"
}
trap cleanup EXIT
snapshot > "$tmp/before"
installed=yes
sudo env DEBIAN_FRONTEND=noninteractive apt-get -y --no-install-recommends install \
    "$dir/melania-native-diagnostic_${version}_amd64.deb" \
    "$dir/melania-native-lock-support_${version}_amd64.deb" \
    "$dir/melania-packaged-preview-fixture_${version}_amd64.deb"
for name in "${packages[@]}"; do
    [[ "$(dpkg-query -W -f='${Status} ${Version}' "$name")" == "install ok installed $version" ]]
done
/usr/bin/python3 -I "$root/native-physical-permit.py" verify-package |
    grep -Fx "MELANIA_PHYSICAL_CANDIDATE_PACKAGE_VERIFIED=$commit"
snapshot > "$tmp/after"
cmp "$tmp/before" "$tmp/after"
[[ ! -e /run/melania-native-physical-preview && ! -L /run/melania-native-physical-preview ]]
# Read-only package verification does not create a permit. The installed
# launcher and manual wrapper both refuse this unadmitted runner.
status=0
result="$(env -i PATH=/usr/bin:/bin LIBSEAT_BACKEND=logind "$root/melania-native" --packaged-session-physical-candidate 2>&1)" || status=$?
[[ "$status" == 78 && "$result" == MELANIA_NATIVE_PHYSICAL_CANDIDATE_REFUSED=true ]]
status=0
result="$(env -i PATH=/usr/bin:/bin "$root/physical-test-session" 2>&1)" || status=$?
[[ "$status" == 78 && "$result" == 'Melania physical candidate: Select an authenticated local Wayland test session manually.' ]]
printf '%s\n' 'MELANIA_PHYSICAL_CANDIDATE_CI_INSTALLATION_AND_REFUSAL_PASS=true'
