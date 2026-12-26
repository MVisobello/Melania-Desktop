#!/usr/bin/env bash
# Exact package and client payload; never install or launch native DRM on host.
set -euo pipefail
export LC_ALL=C
die() { printf '%s\n' "$*" >&2; exit 78; }
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] || die 'Disposable QEMU opt-in required'
login_mode="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-no}"
case "$login_mode" in
  no|YES_DISPOSABLE_QEMU) ;;
  *) die 'Invalid installed native QEMU login opt-in' ;;
esac
login_load="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD:-finite}"
case "$login_mode:$login_load" in
  *:finite|YES_DISPOSABLE_QEMU:persistent|YES_DISPOSABLE_QEMU:startup-refusal|YES_DISPOSABLE_QEMU:runtime-incomplete|YES_DISPOSABLE_QEMU:graphical-lock|YES_DISPOSABLE_QEMU:packaged-preview) ;;
  *) die 'Nondefault login workload requires the disposable display-manager probe' ;;
esac
previous="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS:-}"
previous_commit="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT:-}"
idle_arm="${MELANIA_QEMU_INSTALLED_IDLE_ARM:-}"
if [[ -n "$idle_arm" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:persistent &&
     ( "$idle_arm" == poll || "$idle_arm" == ready ) &&
     -z "$previous" && -z "$previous_commit" ]] ||
    die 'Installed idle comparison needs a single package and a persistent disposable login'
fi
pacing="${MELANIA_QEMU_INSTALLED_PACING_TRACE:-no}"
case "$pacing:$idle_arm" in
  no:*|YES_DISPOSABLE_QEMU:poll|YES_DISPOSABLE_QEMU:ready) ;;
  *) die 'Installed pacing requires an explicit persistent QEMU comparison arm' ;;
esac
if [[ -n "$previous" || -n "$previous_commit" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:persistent &&
     -n "$previous" && "$previous_commit" =~ ^[0-9a-f]{40}$ ]] ||
    die 'Native package transition requires the persistent disposable display-manager probe'
fi
ordinary_lock="${MELANIA_QEMU_PACKAGED_PREVIEW_LOCK:-no}"
case "$ordinary_lock" in
  no) ;;
  YES_DISPOSABLE_QEMU)
    [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:packaged-preview &&
       ( "${MELANIA_QEMU_PACKAGED_PREVIEW_OUTPUTS:-}" == 2 ||
         ( "${MELANIA_QEMU_PACKAGED_PREVIEW_OUTPUTS:-}" == 1 &&
           "${MELANIA_QEMU_PACKAGED_PREVIEW_MIXED_SCALE:-}" == YES_DISPOSABLE_QEMU ) ) ]] ||
      die 'Ordinary lock witness requires an exact installed output profile'
    ;;
  *) die 'Invalid packaged ordinary lock witness setting' ;;
esac
ordinary_s3="${MELANIA_QEMU_PACKAGED_PREVIEW_S3:-no}"
case "$ordinary_s3:$ordinary_lock" in
  no:*|YES_DISPOSABLE_QEMU:YES_DISPOSABLE_QEMU) ;;
  *) die 'Native S3 probe requires the exact locked two-head disposable preview' ;;
esac
ordinary_s3_awake="${MELANIA_QEMU_PACKAGED_PREVIEW_S3_AWAKE:-no}"
case "$ordinary_s3_awake:$ordinary_s3" in
  no:*|YES_DISPOSABLE_QEMU:YES_DISPOSABLE_QEMU) ;;
  *) die 'Awake S3 probe requires the two-head disposable preview' ;;
esac
lock_support="${MELANIA_QEMU_INSTALLED_LOCK_SUPPORT:-}"
if [[ -n "$lock_support" ]]; then
  [[ "$login_mode" == YES_DISPOSABLE_QEMU && ( "$login_load" == finite || "$login_load" == graphical-lock || "$ordinary_lock" == YES_DISPOSABLE_QEMU ) && -z "$previous" ]] ||
    die 'Lock package staging requires the finite disposable display-manager probe or graphical-lock probe'
elif [[ "$login_load" == graphical-lock || "$ordinary_lock" == YES_DISPOSABLE_QEMU ]]; then
  die 'Graphical lock requires the exact optional lock package'
fi
[[ $# == 7 ]] || die "Usage: $0 PACKAGE.deb CLIENT CLOUD.qcow2 CLOUD_SHA256 SOURCE_SHA DEB_VERSION REPORT_DIR"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
preview_shell_deb="${MELANIA_QEMU_PACKAGED_PREVIEW_SHELL_DEB:-}"
preview_outputs="${MELANIA_QEMU_PACKAGED_PREVIEW_OUTPUTS:-}"
preview_mixed_scale="${MELANIA_QEMU_PACKAGED_PREVIEW_MIXED_SCALE:-no}"
# Run all three decision gates from one source checkout. The installed
# probe workflow accepts only hex branch suffixes. dec1/2/3 are
# protocol expiry/Revert/Keep; dec4/5/6 use the real GTK widgets for
# Revert/Keep/expiry. Local runners may use the same typed selector.
preview_scale_decision="${MELANIA_QEMU_PACKAGED_SCALE_DECISION:-}"
if [[ -z "$preview_scale_decision" && "${GITHUB_ACTIONS:-}" == true &&
      "${GITHUB_REF_NAME:-}" =~ ^probe/packaging/native-greetd-packaged-preview-mixed-scale/dec([0123456789abcdef])[0-9a-f]{7,36}$ ]]; then
  case "${BASH_REMATCH[1]}" in
    0) preview_scale_decision=orientation-primary90-revert ;;
    1) preview_scale_decision=expire ;;
    2) preview_scale_decision=revert ;;
    3) preview_scale_decision=keep ;;
    4) preview_scale_decision=gui-revert ;;
    5) preview_scale_decision=gui-keep ;;
    6) preview_scale_decision=gui-expire ;;
    7) preview_scale_decision=gui-revert-175 ;;
    8) preview_scale_decision=revert-175 ;;
    9) preview_scale_decision=repeat-revert ;;
    a) preview_scale_decision=repeat-keep-revert ;;
    b) preview_scale_decision=primary-revert ;;
    c) preview_scale_decision=gui-revert-primary ;;
    d) preview_scale_decision=gui-keep-primary ;;
    e) preview_scale_decision=gui-expire-primary ;;
    f) preview_scale_decision=orientation-right90-revert ;;
  esac
fi
if [[ -z "$preview_scale_decision" && "${GITHUB_ACTIONS:-}" == true &&
      "${GITHUB_REF_NAME:-}" =~ ^probe/packaging/native-greetd-packaged-preview-mixed-scale/dea([12346789abcdf])[0-9a-f]{7,36}$ ]]; then
  case "${BASH_REMATCH[1]}" in
    1) preview_scale_decision=orientation-gui-right90-revert ;;
    2) preview_scale_decision=orientation-right90-keep ;;
    3) preview_scale_decision=orientation-right90-expire ;;
    4) preview_scale_decision=refresh-right-revert ;;
    6) preview_scale_decision=refresh-right-keep ;;
    7) preview_scale_decision=refresh-right-expire ;;
    8) preview_scale_decision=resolution-right-revert ;;
    9) preview_scale_decision=resolution-right-keep ;;
    a) preview_scale_decision=resolution-right-expire ;;
    b) preview_scale_decision=resolution-gui-right-revert ;;
    c) preview_scale_decision=orientation-right90-keep-scale-revert ;;
    d) preview_scale_decision=resolution-right-reject-retry ;;
    f) preview_scale_decision=generic-display-revert ;;
  esac
fi
if [[ -z "$preview_scale_decision" && "${GITHUB_ACTIONS:-}" == true &&
      "${GITHUB_REF_NAME:-}" =~ ^probe/packaging/native-greetd-packaged-preview-mixed-scale/deb([123456789abcdef])[0-9a-f]{7,36}$ ]]; then
  case "${BASH_REMATCH[1]}" in
    1) preview_scale_decision=generic-display-withdrawal ;;
    2) preview_scale_decision=generic-display-withdrawal-preview ;;
    3) preview_scale_decision=generic-display-reconnect ;;
    4) preview_scale_decision=generic-display-lock-revert ;;
    5) preview_scale_decision=generic-display-lock-active-revert ;;
    6) preview_scale_decision=generic-display-lock-s3-revert ;;
    c) preview_scale_decision=generic-display-xwayland-reconnect ;;
    d) preview_scale_decision=generic-display-egl-retry ;;
    e) preview_scale_decision=generic-display-xwayland-lock-s3-revert ;;
    f) preview_scale_decision=generic-display-single-revert ;;
    7) preview_scale_decision=generic-display-withdrawal-app-race ;;
    8) preview_scale_decision=generic-display-withdrawal-shell-race ;;
    9) preview_scale_decision=generic-display-withdrawal-orientation-preview ;;
    a) preview_scale_decision=generic-display-withdrawal-resolution-preview ;;
    b) preview_scale_decision=generic-display-withdrawal-primary ;;
  esac
fi
if [[ -z "$preview_scale_decision" && "${GITHUB_ACTIONS:-}" == true &&
      "${GITHUB_REF_NAME:-}" =~ ^probe/packaging/native-greetd-packaged-preview-mixed-scale/ded([123456789abc])[0-9a-f]{7,36}$ ]]; then
  case "${BASH_REMATCH[1]}" in
    1) preview_scale_decision=generic-display-withdrawal-survivor-scale ;;
    2) preview_scale_decision=generic-display-withdrawal-survivor-orientation ;;
    3) preview_scale_decision=generic-display-withdrawal-survivor-resolution ;;
    4) preview_scale_decision=generic-display-kept-lock-s3-revert ;;
    5) preview_scale_decision=generic-display-single-orientation-revert ;;
    6) preview_scale_decision=generic-display-single-resolution-revert ;;
    7) preview_scale_decision=generic-display-single-refresh-revert ;;
    8) preview_scale_decision=generic-display-single-lock-revert ;;
    9) preview_scale_decision=generic-display-single-lock-s3-revert ;;
    a) preview_scale_decision=generic-display-withdrawal-survivor-scale-shell-repaint ;;
    b) preview_scale_decision=generic-display-kept-raw-lock-s3-revert ;;
    c) preview_scale_decision=generic-display-kept-raw-both-lock-s3-revert ;;
  esac
fi
preview_scale_decision="${preview_scale_decision:-expire}"
case "$preview_scale_decision:$preview_mixed_scale" in
  expire:no|expire:YES_DISPOSABLE_QEMU|revert:YES_DISPOSABLE_QEMU|keep:YES_DISPOSABLE_QEMU|gui-revert:YES_DISPOSABLE_QEMU|gui-keep:YES_DISPOSABLE_QEMU|gui-expire:YES_DISPOSABLE_QEMU|gui-revert-175:YES_DISPOSABLE_QEMU|revert-175:YES_DISPOSABLE_QEMU|repeat-revert:YES_DISPOSABLE_QEMU|repeat-keep-revert:YES_DISPOSABLE_QEMU|primary-revert:YES_DISPOSABLE_QEMU|gui-revert-primary:YES_DISPOSABLE_QEMU|gui-keep-primary:YES_DISPOSABLE_QEMU|gui-expire-primary:YES_DISPOSABLE_QEMU|orientation-right90-revert:YES_DISPOSABLE_QEMU|orientation-primary90-revert:YES_DISPOSABLE_QEMU|orientation-gui-right90-revert:YES_DISPOSABLE_QEMU|orientation-right90-keep:YES_DISPOSABLE_QEMU|orientation-right90-expire:YES_DISPOSABLE_QEMU|orientation-right90-keep-scale-revert:YES_DISPOSABLE_QEMU|refresh-right-revert:YES_DISPOSABLE_QEMU|refresh-right-keep:YES_DISPOSABLE_QEMU|refresh-right-expire:YES_DISPOSABLE_QEMU|resolution-right-revert:YES_DISPOSABLE_QEMU|resolution-right-keep:YES_DISPOSABLE_QEMU|resolution-right-expire:YES_DISPOSABLE_QEMU|resolution-gui-right-revert:YES_DISPOSABLE_QEMU|resolution-right-reject-retry:YES_DISPOSABLE_QEMU|generic-display-revert:YES_DISPOSABLE_QEMU|generic-display-single-revert:YES_DISPOSABLE_QEMU|generic-display-single-orientation-revert:YES_DISPOSABLE_QEMU|generic-display-single-resolution-revert:YES_DISPOSABLE_QEMU|generic-display-single-refresh-revert:YES_DISPOSABLE_QEMU|generic-display-single-lock-revert:YES_DISPOSABLE_QEMU|generic-display-single-lock-s3-revert:YES_DISPOSABLE_QEMU|generic-display-egl-retry:YES_DISPOSABLE_QEMU|generic-display-withdrawal:YES_DISPOSABLE_QEMU|generic-display-withdrawal-preview:YES_DISPOSABLE_QEMU|generic-display-reconnect:YES_DISPOSABLE_QEMU|generic-display-xwayland-reconnect:YES_DISPOSABLE_QEMU|generic-display-withdrawal-app-race:YES_DISPOSABLE_QEMU|generic-display-withdrawal-shell-race:YES_DISPOSABLE_QEMU|generic-display-withdrawal-orientation-preview:YES_DISPOSABLE_QEMU|generic-display-withdrawal-resolution-preview:YES_DISPOSABLE_QEMU|generic-display-withdrawal-primary:YES_DISPOSABLE_QEMU|generic-display-withdrawal-survivor-scale:YES_DISPOSABLE_QEMU|generic-display-withdrawal-survivor-scale-shell-repaint:YES_DISPOSABLE_QEMU|generic-display-withdrawal-survivor-orientation:YES_DISPOSABLE_QEMU|generic-display-withdrawal-survivor-resolution:YES_DISPOSABLE_QEMU|generic-display-lock-revert:YES_DISPOSABLE_QEMU|generic-display-lock-active-revert:YES_DISPOSABLE_QEMU|generic-display-lock-s3-revert:YES_DISPOSABLE_QEMU|generic-display-kept-lock-s3-revert:YES_DISPOSABLE_QEMU|generic-display-kept-raw-lock-s3-revert:YES_DISPOSABLE_QEMU|generic-display-kept-raw-both-lock-s3-revert:YES_DISPOSABLE_QEMU|generic-display-xwayland-lock-s3-revert:YES_DISPOSABLE_QEMU) ;;
  *) die 'Invalid packaged scale decision or non-mixed decision scope' ;;
esac
case "$preview_mixed_scale" in
  no) ;;
  YES_DISPOSABLE_QEMU)
    [[ "$login_load" == packaged-preview && ( "$preview_scale_decision" == generic-display-single-* && "$preview_outputs" == 1 ||
       "$preview_scale_decision" != generic-display-single-* && "$preview_outputs" == 2 ) ]] ||
      die 'Installed display preview requires the exact disposable output count'
    case "$preview_scale_decision" in
      generic-display-lock-revert|generic-display-lock-active-revert|generic-display-single-lock-revert)
        [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU && "$ordinary_s3" == no && -n "$lock_support" ]] ||
          die 'Combined preview requires the real installed PAM package';;
      generic-display-lock-s3-revert|generic-display-kept-lock-s3-revert|generic-display-kept-raw-lock-s3-revert|generic-display-kept-raw-both-lock-s3-revert|generic-display-xwayland-lock-s3-revert|generic-display-single-lock-s3-revert)
        [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU && "$ordinary_s3" == YES_DISPOSABLE_QEMU &&
           "$ordinary_s3_awake" == no && -n "$lock_support" ]] ||
          die 'Combined protected display wake requires real locked S3/PAM support';;
      *)
        [[ "$ordinary_lock" == no && "$ordinary_s3" == no && -z "$lock_support" ]] ||
          die 'Ordinary mixed-scale preview cannot inherit lock support';;
    esac
    ;;
  *) die 'Invalid packaged mixed-scale preview setting' ;;
esac
if [[ "$login_load" == packaged-preview ]]; then
  preview_outputs="${preview_outputs:-1}"
  [[ "$preview_outputs" =~ ^[12]$ && -n "$preview_shell_deb" &&
     ( -z "$lock_support" || "$ordinary_lock" == YES_DISPOSABLE_QEMU ) ]] ||
    die 'Packaged preview requires its separate fixture shell archive'
  preview_shell_deb="$(realpath -e "$preview_shell_deb")"
  [[ -f "$preview_shell_deb" &&
     "$(dpkg-deb -f "$preview_shell_deb" Package)" == melania-packaged-preview-fixture &&
     "$(dpkg-deb -f "$preview_shell_deb" Architecture)" == amd64 ]] ||
    die 'Packaged preview shell archive identity mismatch'
elif [[ -n "$preview_shell_deb" || -n "$preview_outputs" ]]; then
  die 'Packaged preview shell archive is isolated to its own workload'
fi
deb="$(realpath -e "$1")"
client="$(realpath -e "$2")"
image="$(realpath -e "$3")"
image_hash="$4"
source_sha="$5"
deb_version="$6"
[[ "$image_hash" =~ ^[0-9a-f]{64}$ && "$source_sha" =~ ^[0-9a-f]{40}$ ]] || die 'Expected exact image and source hashes'
[[ -f "$deb" && -x "$client" && -f "$image" ]] || die 'Required package, client or image missing'
dpkg --validate-version "$deb_version"
[[ "$(dpkg-deb -f "$deb" Package)" == melania-native-diagnostic &&
   "$(dpkg-deb -f "$deb" Architecture)" == amd64 &&
   "$(dpkg-deb -f "$deb" Version)" == "$deb_version" ]] || die 'Wrong package'
if [[ -n "$lock_support" ]]; then
  lock_support="$(realpath -e "$lock_support")"
  [[ -f "$lock_support" &&
     "$(dpkg-deb -f "$lock_support" Package)" == melania-native-lock-support &&
     "$(dpkg-deb -f "$lock_support" Architecture)" == amd64 &&
     "$(dpkg-deb -f "$lock_support" Version)" == "$deb_version" ]] || die 'Wrong lock support package'
fi
shell_startup="${MELANIA_QEMU_INSTALLED_SHELL_STARTUP:-no}"
case "$shell_startup" in
  no|YES_DISPOSABLE_QEMU|AUTH_DISPOSABLE_QEMU) ;;
  *) die 'Invalid installed native shell startup opt-in' ;;
esac
panel_client="${MELANIA_QEMU_INSTALLED_RETAINED_PANEL_CLIENT:-}"
panel_layer_lib="${MELANIA_QEMU_INSTALLED_RETAINED_PANEL_LAYER_LIB:-}"
if [[ -n "$panel_client" || -n "$panel_layer_lib" ]]; then
  [[ "$login_load" == graphical-lock && -n "$panel_client" && -n "$panel_layer_lib" ]] ||
    die 'Retained panel payload is only valid for installed graphical lock'
  panel_client="$(realpath -e "$panel_client")"
  panel_layer_lib="$(realpath -e "$panel_layer_lib")"
  [[ -f "$panel_client" && -x "$panel_client" && -f "$panel_layer_lib" ]] ||
    die 'Missing exact built GTK panel or layer library'
fi
if [[ "$shell_startup" != no && ( "$login_load" != graphical-lock || -z "$panel_client" ) ]]; then
  die 'Installed shell startup requires its exact panel payload and display-manager fixture'
fi
desktop_client="${MELANIA_QEMU_INSTALLED_DESKTOP_CLIENT:-}"
if [[ -n "$desktop_client" ]]; then
  [[ "$shell_startup" == YES_DISPOSABLE_QEMU || "$shell_startup" == AUTH_DISPOSABLE_QEMU ]] ||
    die 'Desktop payload requires isolated installed shell startup'
  desktop_client="$(realpath -e "$desktop_client")"
  [[ -f "$desktop_client" && -x "$desktop_client" ]] || die 'Missing built GTK desktop'
fi
desktop_pointer="${MELANIA_QEMU_INSTALLED_DESKTOP_POINTER:-no}"
settings_client="${MELANIA_QEMU_INSTALLED_SETTINGS_CLIENT:-}"
if [[ "$desktop_pointer" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
  [[ -n "$settings_client" ]] || die 'Missing exact built Settings client'
  settings_client="$(realpath -e "$settings_client")"
  [[ -f "$settings_client" && -x "$settings_client" ]] || die 'Invalid built Settings client'
elif [[ -n "$settings_client" ]]; then
  die 'Settings payload is isolated to its own workload'
fi
case "$desktop_pointer" in
  no) ;;
  START_LOCK_DISPOSABLE_QEMU)
    [[ "$shell_startup" == AUTH_DISPOSABLE_QEMU && -n "$desktop_client" ]] ||
      die 'Start lock proof requires the installed authenticated wallpaper profile'
    ;;
  YES_DISPOSABLE_QEMU|START_DISPOSABLE_QEMU|START_SEARCH_DISPOSABLE_QEMU|START_SETTINGS_DISPOSABLE_QEMU)
    [[ "$shell_startup" == YES_DISPOSABLE_QEMU && -n "$desktop_client" ]] ||
      die 'Desktop pointer proof requires the installed unlocked wallpaper profile'
    ;;
  *) die 'Invalid installed desktop pointer opt-in' ;;
esac
lock_client="${MELANIA_QEMU_INSTALLED_GRAPHICAL_CLIENT:-}"
if [[ "$login_load" == graphical-lock ]]; then
  [[ -n "$lock_client" ]] || die 'Missing original graphical witness client'
  lock_client="$(realpath -e "$lock_client")"
  [[ -f "$lock_client" && -x "$lock_client" ]] || die 'Invalid original graphical witness client'
elif [[ -n "$lock_client" ]]; then
  die 'Graphical lock client is isolated to its own workload'
fi
previous_version=
if [[ -n "$previous" ]]; then
  previous="$(realpath -e "$previous")"
  [[ -f "$previous" && "$previous" != "$deb" && "$previous_commit" != "$source_sha" &&
     "$(dpkg-deb -f "$previous" Package)" == melania-native-diagnostic &&
     "$(dpkg-deb -f "$previous" Architecture)" == amd64 ]] || die 'Wrong previous diagnostic package'
  previous_version="$(dpkg-deb -f "$previous" Version)"
  dpkg --validate-version "$previous_version"
  dpkg --compare-versions "$previous_version" lt "$deb_version" || die 'Previous version must be older'
fi
[[ "$(sha256sum < "$image" | cut -d' ' -f1)" == "$image_hash" ]] || die 'Cloud image checksum mismatch'
mkdir -p "$7"
report="$(realpath -e "$7")"
[[ ! -e "$report/serial.log" ]] || die 'Use a fresh report directory'
work="$(mktemp -d)"
observer=
display_bus_pid=
display_observer=
trap 'for pid in "$observer" "$display_observer" "$display_bus_pid"; do
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
done; rm -rf "$work"' EXIT
cd "$work"
qemu-img create -q -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
mkdir payload
cp "$deb" payload/candidate.deb
install -m 0555 "$client" payload/client
install -m 0444 "$root/scripts/qemu-native-diagnostic-package-guest.sh" payload/guest.sh
install -m 0444 "$root/scripts/qemu-native-package-apt.sh" payload/guest-apt.sh
printf '%s\n' "$source_sha" > payload/expected-commit
printf '%s\n' "$deb_version" > payload/expected-version
files=(candidate.deb client guest.sh guest-apt.sh expected-commit expected-version)
if [[ -n "$lock_support" ]]; then
  cp "$lock_support" payload/lock-support.deb
  files+=(lock-support.deb)
fi
if [[ -n "$previous" ]]; then
  cp "$previous" payload/previous.deb
  printf '%s\n' "$previous_commit" > payload/previous-commit
  printf '%s\n' "$previous_version" > payload/previous-version
  files+=(previous.deb previous-commit previous-version)
fi
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  install -m 0444 "$root/scripts/qemu-native-session-greeter.py" payload/login-greeter.py
  install -m 0444 "$root/scripts/qemu-native-login-guest.sh" payload/login-guest.sh
  install -m 0444 "$root/scripts/qemu-native-login-session.sh" payload/login-session.sh
  install -m 0444 "$root/scripts/qemu-native-labwc-client.sh" payload/login-labwc-client.sh
  printf '%s\n' YES_DISPOSABLE_QEMU > payload/login-opt-in
  files+=(login-greeter.py login-guest.sh login-session.sh login-labwc-client.sh login-opt-in)
  if [[ "$login_load" == persistent ]]; then
    printf '%s\n' persistent > payload/login-workload
    install -m 0444 "$root/scripts/measure-native-resources.py" payload/login-measure.py
    files+=(login-workload login-measure.py)
    if [[ -n "$idle_arm" ]]; then
      printf '%s\n' "$idle_arm" > payload/login-idle-arm
      files+=(login-idle-arm)
      if [[ "$pacing" == YES_DISPOSABLE_QEMU ]]; then
        printf '%s\n' YES_DISPOSABLE_QEMU > payload/login-pacing-trace
        files+=(login-pacing-trace)
      fi
    fi
  elif [[ "$login_load" == startup-refusal ]]; then
    printf '%s\n' startup-refusal > payload/login-workload
    files+=(login-workload)
  elif [[ "$login_load" == runtime-incomplete ]]; then
    printf '%s\n' runtime-incomplete > payload/login-workload
    install -m 0444 "$root/scripts/qemu-native-runtime-retirement.py" payload/login-runtime-witness.py
    files+=(login-workload login-runtime-witness.py)
  elif [[ "$login_load" == packaged-preview ]]; then
    printf '%s\n' packaged-preview > payload/login-workload
    install -m 0444 "$root/scripts/qemu-native-packaged-preview-session.sh" payload/login-packaged-preview-session.sh
    install -m 0444 "$preview_shell_deb" payload/packaged-preview-shell.deb
    printf '%s\n' "$preview_outputs" > payload/packaged-preview-outputs
    # The ISO preserves Rock Ridge modes; both original single and dual
    # cohorts must be immutable for the archive's explicit lock admission.
    chmod 0444 payload/packaged-preview-outputs
    files+=(login-workload login-packaged-preview-session.sh packaged-preview-shell.deb packaged-preview-outputs)
    if [[ "$preview_mixed_scale" == YES_DISPOSABLE_QEMU ]]; then
      printf '%s\n' "mixed-scale-$preview_scale_decision" > payload/packaged-preview-mixed-scale
      chmod 0444 payload/packaged-preview-mixed-scale
      files+=(packaged-preview-mixed-scale)
    fi
    if [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU ]]; then
      printf '%s\n' ordinary-lock > payload/packaged-preview-lock
      chmod 0444 payload/packaged-preview-lock
      files+=(packaged-preview-lock)
      if [[ "$ordinary_s3" == YES_DISPOSABLE_QEMU ]]; then
        printf '%s\n' deep > payload/packaged-preview-s3
        chmod 0444 payload/packaged-preview-s3
        files+=(packaged-preview-s3)
        if [[ "$ordinary_s3_awake" == YES_DISPOSABLE_QEMU ]]; then
          printf '%s\n' before-lock > payload/packaged-preview-s3-awake
          chmod 0444 payload/packaged-preview-s3-awake
          files+=(packaged-preview-s3-awake)
        fi
      fi
    fi
  elif [[ "$login_load" == graphical-lock ]]; then
    printf '%s\n' graphical-lock > payload/login-workload
    install -m 0444 "$root/scripts/qemu-native-installed-lock-session.sh" payload/login-lock-session.sh
    install -m 0555 "$lock_client" payload/lock-client
    files+=(login-workload login-lock-session.sh lock-client)
    if [[ -n "$panel_client" ]]; then
      case "$shell_startup" in
        YES_DISPOSABLE_QEMU) printf '%s\n' INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ;;
        AUTH_DISPOSABLE_QEMU) printf '%s\n' INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ;;
        no) printf '%s\n' INSTALLED_LOCK_DISPOSABLE_QEMU ;;
      esac > payload/panel-opt-in
      install -m 0555 "$panel_client" payload/melania-panel
      install -m 0444 "$panel_layer_lib" payload/libgtk4-layer-shell.so.0
      files+=(panel-opt-in melania-panel libgtk4-layer-shell.so.0)
      if [[ -n "$desktop_client" ]]; then
        printf '%s\n' "$shell_startup" > payload/desktop-opt-in
        install -m 0555 "$desktop_client" payload/melania-desktop-surface
        install -m 0444 "$root/melania-desktop-surface/assets/wallpaper.png" payload/wallpaper.png
        files+=(desktop-opt-in melania-desktop-surface wallpaper.png)
        if [[ "$desktop_pointer" != no ]]; then
          printf '%s\n' "$desktop_pointer" > payload/desktop-pointer-opt-in
          files+=(desktop-pointer-opt-in)
        fi
        if [[ -n "$settings_client" ]]; then
          install -m 0555 "$settings_client" payload/melania-settings
          files+=(melania-settings)
        fi
      fi
    fi
  fi
fi
(cd payload && sha256sum "${files[@]}" > SHA256SUMS)
cp payload/SHA256SUMS "$report/payload.sha256"
printf '%s\n' "$image_hash" > "$report/cloud-image.sha256"
iso_identity=()
if [[ "$shell_startup" != no || "$ordinary_lock" == YES_DISPOSABLE_QEMU ||\
      "$preview_mixed_scale" == YES_DISPOSABLE_QEMU ]]; then
  # These installed probes independently require root-owned immutable witnesses.
  iso_identity=(-uid 0 -gid 0)
fi
genisoimage -quiet -R -J "${iso_identity[@]}" -V MELANIA_PKG -o payload.iso payload
cat > meta-data <<'YAML'
instance-id: melania-diagnostic-package-vm
local-hostname: melania-package-qemu
YAML
cat > user-data <<'YAML'
#cloud-config
growpart:
  mode: auto
  devices: ["/"]
resize_rootfs: true
ssh_pwauth: false
package_update: false
package_upgrade: false
runcmd:
  - [bash, -c, 'code=0; mkdir -p /mnt/melania-native-package; mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_PKG /mnt/melania-native-package && MELANIA_QEMU_INSTALLED_NATIVE=YES_DISPOSABLE_QEMU bash /mnt/melania-native-package/guest.sh > /dev/ttyS0 2>&1 || code=$?; echo MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=$code > /dev/ttyS0; sync; poweroff -f']
YAML
if [[ "$ordinary_s3" == YES_DISPOSABLE_QEMU ]]; then
  # Use a literal command, not an awk replacement (ampersands are special
  # there). Record a regular log while streaming the live observer markers.
  sed '/^runcmd:$/,$d' user-data > user-data.s3
  cat >> user-data.s3 <<'YAML'
runcmd:
  - - bash
    - -c
    - |
      set -o pipefail
      umask 077
      export TERM=dumb
      code=0
      mkdir -p /mnt/melania-native-package
      mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_PKG /mnt/melania-native-package &&
        MELANIA_QEMU_INSTALLED_NATIVE=YES_DISPOSABLE_QEMU bash /mnt/melania-native-package/guest.sh </dev/null 2>&1 |
          tee /run/melania-package-guest.log >> /dev/ttyS0 || code=$?
      echo MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=$code > /dev/ttyS0
      sync
      poweroff -f
YAML
  # Validate the actual generated shell, not the outer shell's here-doc.
  sed -n 's/^      //p' user-data.s3 | bash -n
  mv user-data.s3 user-data
fi
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  # The packaged service stays masked; the disposable guest starts a
  # dedicated transient service with its own immutable PAM fixture command.
  awk -v s3="$ordinary_s3" '
    /^runcmd:$/ {
      print "bootcmd:"
      print "  - [systemctl, mask, --runtime, greetd.service]"
      if (s3 == "YES_DISPOSABLE_QEMU")
        print "  - [systemctl, mask, --runtime, serial-getty@ttyS0.service]"
    }
    { print }
  ' user-data > user-data.login
  mv user-data.login user-data
fi
cloud-localds seed.iso user-data meta-data
status=0
watchdog=(timeout --signal=TERM --kill-after=10s 1200s)
if [[ "$login_mode" == YES_DISPOSABLE_QEMU &&
      ( "$login_load" == startup-refusal || "$login_load" == runtime-incomplete ) ]]; then
  watchdog=(python3 "$root/scripts/watch-qemu-package-refusal.py" --serial "$report/serial.log"
    --receipt "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" --)
fi
display=(-vga virtio)
display_backend=none
if [[ "$preview_outputs" == 1 && "$preview_scale_decision" == generic-display-single-refresh-revert ]]; then
  # The default 1280x800 virtual EDID offers only its preferred timing.
  # A single 1024x768 virtual scanout exposes the EDID's established
  # 60Hz mode as well as the preferred timing. The guest still must
  # independently enumerate an alternate actual same-extent mode.
  display=(-vga none -device virtio-vga,id=melania-display,max_outputs=1,xres=1024,yres=768,edid=on)
  printf '%s\n' 'MELANIA_QEMU_SINGLE_REFRESH_HOST_PREFERRED_EXTENT=1024x768' > "$report/single-refresh-host.txt"
fi
if [[ "$preview_outputs" == 1 && "$preview_scale_decision" == generic-display-single-lock-* ]]; then
  # The host screenshot oracle names the actual single virtual GPU.
  # Do not create a second connector or a synthetic black screenshot.
  display=(-vga none -device virtio-vga,id=melania-display,max_outputs=1)
fi
if [[ "$preview_outputs" == 2 ]]; then
  # max_outputs exposes a DRM connector, but it does not connect a monitor.
  # Attach only through this disposable VM's host display backend.
  display=(-vga none -device virtio-vga,id=melania-display,max_outputs=2)
  install -d -m 0700 "$work/display-bus"
  display_socket="$work/display-bus/control"
  dbus-daemon --session --nofork --address="unix:path=$display_socket" > "$report/display-bus.log" 2>&1 &
  display_bus_pid=$!
  for ((attempt=0;attempt<50;attempt++)); do
    [[ -S "$display_socket" ]] && break
    kill -0 "$display_bus_pid" 2>/dev/null || break
    sleep .1
  done
  [[ -S "$display_socket" ]] || die 'Private display bus did not start'
  display_backend="dbus,addr=unix:path=$display_socket"
  withdrawal_args=()
  if [[ "$preview_scale_decision" == generic-display-withdrawal || "$preview_scale_decision" == generic-display-withdrawal-preview ||
      "$preview_scale_decision" == generic-display-withdrawal-app-race || "$preview_scale_decision" == generic-display-withdrawal-shell-race ||
      "$preview_scale_decision" == generic-display-withdrawal-orientation-preview || "$preview_scale_decision" == generic-display-withdrawal-resolution-preview ||
      "$preview_scale_decision" == generic-display-withdrawal-primary || "$preview_scale_decision" == generic-display-withdrawal-survivor-* || "$preview_scale_decision" == generic-display-*reconnect ]]; then
    withdrawal_args=(--withdraw-after-installed-idle)
    if [[ "$preview_scale_decision" == generic-display-*reconnect ]]; then withdrawal_args+=(--reconnect-after-installed-idle); fi
    if [[ "$preview_scale_decision" == generic-display-withdrawal-primary || "$preview_scale_decision" == generic-display-withdrawal-survivor-* ]]; then withdrawal_args+=(--withdraw-primary); fi
  fi
  MELANIA_QEMU_VIRTUAL_EDID_HOST=YES_DISPOSABLE_QEMU \
    python3 "$root/scripts/qemu-native-dual-edid-host.py" --private-socket "$display_socket" \
      --serial "$report/serial.log" --before 60 --connect-for-boot "${withdrawal_args[@]}" > "$report/second-display-host.log" 2>&1 &
  display_observer=$!
fi
lock_device=()
phase_serial=()
if [[ "$login_load" == graphical-lock ]]; then
  display=(-vga none -device virtio-vga,id=melania-display,max_outputs=2)
  lock_device=(-qmp "unix:$work/melania-qmp.sock,server=on,wait=off"
    -device virtio-serial-pci,id=lockbus
    -chardev "socket,id=lockphase,path=$work/lock-phase.sock,server=on,wait=off"
    -device virtserialport,bus=lockbus.0,chardev=lockphase,name=org.melania.lock-hold)
  panel_observer=()
  if [[ "$shell_startup" == YES_DISPOSABLE_QEMU ]]; then
    if [[ -n "$desktop_client" ]]; then
      if [[ "$desktop_pointer" == YES_DISPOSABLE_QEMU ]]; then
        panel_observer+=(--installed-desktop-pointer)
      elif [[ "$desktop_pointer" == START_DISPOSABLE_QEMU ]]; then
        panel_observer+=(--installed-start-pointer)
      elif [[ "$desktop_pointer" == START_SEARCH_DISPOSABLE_QEMU ]]; then
        panel_observer+=(--installed-start-search)
      elif [[ "$desktop_pointer" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
        panel_observer+=(--installed-start-settings)
      else
        panel_observer+=(--installed-desktop-startup)
      fi
    else
      panel_observer+=(--installed-shell-startup)
    fi
  elif [[ "$shell_startup" == AUTH_DISPOSABLE_QEMU ]]; then
    if [[ -n "$desktop_client" ]]; then
      if [[ "$desktop_pointer" == START_LOCK_DISPOSABLE_QEMU ]]; then
        panel_observer+=(--installed-start-lock)
      else
        panel_observer+=(--installed-desktop-lock)
      fi
    else
      panel_observer+=(--installed-empty-shell-lock)
    fi
  elif [[ -n "$panel_client" ]]; then
    panel_observer+=(--installed-retained-panel)
  fi
  python3 "$root/scripts/qemu-live-lock-hold-host.py" --serial "$report/serial.log" \
    --qmp "$work/melania-qmp.sock" --phase "$work/lock-phase.sock" --report "$report" \
    --timeout 1170 --installed-graphical-auth "${panel_observer[@]}" > "$report/qmp-installed-lock.log" 2>&1 &
  observer=$!
elif [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU ]]; then
  lock_device=(-qmp "unix:$work/melania-qmp.sock,server=on,wait=off"
    -device virtio-serial-pci,id=lockbus
    -chardev "socket,id=lockphase,path=$work/lock-phase.sock,server=on,wait=off"
    -device virtserialport,bus=lockbus.0,chardev=lockphase,name=org.melania.lock-hold)
  ordinary_observer=(--ordinary-packaged --ordinary-output-count "$preview_outputs")
  if [[ "$ordinary_s3" == YES_DISPOSABLE_QEMU ]]; then
    # S3 can reset virtio-console and close the phase connection before
    # the host can finish checking scanout. Use a separate legacy UART.
    ordinary_observer+=(--ordinary-s3 --wake-credential-socket "$work/wake-credential.sock")
    [[ "$ordinary_s3_awake" != YES_DISPOSABLE_QEMU ]] || ordinary_observer+=(--ordinary-s3-awake)
    if [[ "$preview_scale_decision" == generic-display-kept-raw*-lock-s3-revert ]]; then ordinary_observer+=(--ordinary-kept-raw); fi
    if [[ "$preview_scale_decision" == generic-display-kept-raw-both-lock-s3-revert ]]; then ordinary_observer+=(--ordinary-kept-raw-both); fi
    lock_device=(-qmp "unix:$work/melania-qmp.sock,server=on,wait=off"
      -chardev "socket,id=lockphase,path=$work/lock-phase.sock,server=on,wait=off"
      -device virtio-serial-pci,id=lockbus
      -chardev "socket,id=wakecred,path=$work/wake-credential.sock,server=on,wait=off"
      -device virtserialport,bus=lockbus.0,chardev=wakecred,name=org.melania.wake-credential)
    phase_serial=(-serial chardev:lockphase)
  fi
  python3 "$root/scripts/qemu-live-lock-hold-host.py" --serial "$report/serial.log" \
    --qmp "$work/melania-qmp.sock" --phase "$work/lock-phase.sock" --report "$report" \
    --timeout 1170 "${ordinary_observer[@]}" > "$report/qmp-ordinary-lock.log" 2>&1 &
  observer=$!
fi
power_args=()
trace_args=()
firmware_args=()
vm_cpu=max
firmware="${MELANIA_QEMU_PACKAGED_PREVIEW_FIRMWARE:-bios}"
case "$firmware" in
  bios) ;;
  forky-ovmf)
    [[ "$ordinary_s3" == YES_DISPOSABLE_QEMU ]] || die 'Forky firmware is scoped to the disposable S3 probe'
    [[ -r /usr/share/OVMF/OVMF_CODE_4M.fd && -r /usr/share/OVMF/OVMF_VARS_4M.fd ]] ||
      die 'Forky probe requires OVMF'
    cp /usr/share/OVMF/OVMF_VARS_4M.fd "$work/OVMF_VARS.fd"
    firmware_args=(-drive if=pflash,unit=0,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd
                   -drive "if=pflash,unit=1,format=raw,file=$work/OVMF_VARS.fd")
    vm_cpu=max,avx2=off
    ;;
  *) die 'Invalid disposable package firmware' ;;
esac
if [[ "$ordinary_s3" == YES_DISPOSABLE_QEMU ]]; then
  power_args=(-global ICH9-LPC.disable_s3=0)
  # Match the existing real S3 fixture: virtio-vga's legacy VGA transport
  # can go inactive on wake even when kernel DRM page flips still complete.
  # Preserve the same display device ID, backend, and two connected heads.
  display=(-vga none -device virtio-gpu-pci,id=melania-display,max_outputs=2)
  qemu-system-x86_64 --version > "$report/qemu-s3-version.log"
  qemu-system-x86_64 -trace help > "$work/qemu-trace-features" 2>&1 || true
  awk '$1 ~ /^virtio_gpu_cmd_(set_scanout|set_scanout_blob|res_create_2d|res_unref|res_flush)$/ { print $1 }' \
    "$work/qemu-trace-features" > "$report/qemu-s3-trace-events.txt"
  if [[ -s "$report/qemu-s3-trace-events.txt" ]]; then
    trace_args=(-trace "events=$report/qemu-s3-trace-events.txt" -D "$report/qemu-s3-virtio-gpu.log")
  fi
fi
# The ordinary combined lock profile uses a single virtio input
# keyboard instead of the intermittent USB HID transport. The host still
# delivers real QMP keyboard events; the guest still proves PAM and KMS.
keyboard=(-device usb-kbd,bus=melania-usb.0)
machine=q35,accel=tcg
case "$preview_scale_decision" in
  generic-display-lock-revert|generic-display-lock-active-revert|generic-display-single-lock-revert)
    [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU && "$ordinary_s3" != YES_DISPOSABLE_QEMU ]] ||
      die 'Unexpected virtio keyboard fixture scope'
    keyboard=(-device virtio-keyboard-pci,id=melania-native-keyboard)
    machine=q35,accel=tcg,i8042=off
    printf '%s\n' 'MELANIA_QEMU_ORDINARY_LOCK_HOST_VIRTIO_KEYBOARD=true' > "$report/ordinary-keyboard.txt"
    ;;
esac
"${watchdog[@]}" qemu-system-x86_64 \
  "${power_args[@]}" "${trace_args[@]}" "${firmware_args[@]}" -nodefaults -machine "$machine" -cpu "$vm_cpu" -smp 2 -m 3072 \
  -display "$display_backend" "${display[@]}" "${lock_device[@]}" -serial "file:$report/serial.log" "${phase_serial[@]}" -monitor none -no-reboot \
  -device qemu-xhci,id=melania-usb "${keyboard[@]}" \
  -device usb-tablet,bus=melania-usb.0 -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 || status=$?
[[ -s "$report/serial.log" ]] || die 'Guest produced no serial evidence'
sed 's/\r$//' "$report/serial.log" > "$report/serial.normalized.log"
((status==0)) || die "QEMU failed with status $status; inspect serial evidence"
if [[ -n "$display_observer" ]]; then
  # The guest is already powered off and its normalized serial is complete.
  # Do not let a host observer wait for an impossible future guest receipt.
  # Preserve the log and reject the run rather than fabricating a host ACK.
  case "$preview_scale_decision" in
    generic-display-withdrawal|generic-display-withdrawal-preview|generic-display-withdrawal-app-race|generic-display-withdrawal-shell-race|generic-display-withdrawal-orientation-preview|generic-display-withdrawal-resolution-preview|generic-display-withdrawal-primary|generic-display-withdrawal-survivor-scale|generic-display-withdrawal-survivor-scale-shell-repaint|generic-display-withdrawal-survivor-orientation|generic-display-withdrawal-survivor-resolution|generic-display-reconnect|generic-display-xwayland-reconnect)
      if ! grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ROOT_DISCONNECTED=true' "$report/serial.normalized.log" ||
         { [[ "$preview_scale_decision" == generic-display-*reconnect ]] &&
           ! grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ROOT_CONNECTED=true' "$report/serial.normalized.log"; }; then
        kill "$display_observer" 2>/dev/null || true
        wait "$display_observer" 2>/dev/null || true
        display_observer=
        die 'Guest powered off without required real connector receipt; inspect serial and host logs'
      fi
      ;;
  esac
  wait "$display_observer" || die 'Host did not connect the second virtual monitor'
  display_observer=
  [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_SECOND_DISPLAY_HOST_CONNECTED=true' "$report/second-display-host.log")" == 1 ]] ||
    die 'Missing bounded host connection receipt for the second virtual monitor'
  if [[ "$preview_scale_decision" == generic-display-withdrawal || "$preview_scale_decision" == generic-display-withdrawal-preview ||
      "$preview_scale_decision" == generic-display-withdrawal-app-race || "$preview_scale_decision" == generic-display-withdrawal-shell-race ||
      "$preview_scale_decision" == generic-display-withdrawal-orientation-preview || "$preview_scale_decision" == generic-display-withdrawal-resolution-preview ||
      "$preview_scale_decision" == generic-display-withdrawal-primary || "$preview_scale_decision" == generic-display-withdrawal-survivor-* || "$preview_scale_decision" == generic-display-*reconnect ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_HOST_ACK=true' "$report/second-display-host.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_HOST_READY=true' "$report/serial.normalized.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ROOT_DISCONNECTED=true' "$report/serial.normalized.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_WITHDRAWAL_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
      die 'No independently observed installed connector withdrawal and retained app lifecycle'
    case "$preview_scale_decision" in
      generic-display-withdrawal-orientation-preview)
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_ACTIVE_GEOMETRY_WITHDRAWAL_VERIFIED=orientation' "$report/serial.normalized.log")" == 1 ]] || die 'Missing actual active orientation proof' ;;
      generic-display-withdrawal-resolution-preview)
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_ACTIVE_GEOMETRY_WITHDRAWAL_VERIFIED=resolution' "$report/serial.normalized.log")" == 1 ]] || die 'Missing actual active raw resolution proof' ;;
      generic-display-withdrawal-survivor-*)
        [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_PRIMARY_HOST_ARMED=true' "$report/second-display-host.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_SELECTED_SURVIVOR_WITHDRAWAL_PASS=true' "$report/serial.normalized.log")" == 1 ]] || die 'Missing selected original survivor rollback with real primary loss' ;;
      generic-display-withdrawal-primary)
        [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_PRIMARY_HOST_ARMED=true' "$report/second-display-host.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_PRIMARY_WITHDRAWAL_PASS=true' "$report/serial.normalized.log")" == 1 ]] || die 'Missing actual primary loss and automatic shell reflow proof' ;;
    esac
  fi
  if [[ "$preview_scale_decision" == generic-display-egl-retry ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_GENERIC_EGL_RETRY_PASS=true' "$report/serial.normalized.log")" == 1 &&
       "$(grep -c '^MELANIA_NATIVE_INSTALLED_TYPED_EGL_TEST_INJECTED ' "$report/serial.normalized.log")" == 1 &&
       "$(grep -c '^MELANIA_NATIVE_INSTALLED_TYPED_EGL_CONTEXT_REBUILT ' "$report/serial.normalized.log")" == 1 ]] ||
      die 'Missing explicit one-shot installed typed EGL retry and original KMS receipt'
  fi
  if [[ "$preview_scale_decision" == generic-display-*reconnect ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_HOST_ACK=true' "$report/second-display-host.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_HOST_READY=true' "$report/serial.normalized.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ROOT_CONNECTED=true' "$report/serial.normalized.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_RECONNECT_PASS=true' "$report/serial.normalized.log")" == 1 ]] &&
       awk '
         /MELANIA_NATIVE_INSTALLED_WITHDRAWAL_WORKER_REPROBED sequence=/ {
           n=$NF; sub(/^sequence=/,"",n); withdrawn=n+0
         }
         /MELANIA_NATIVE_INSTALLED_RECONNECT_WORKER_REPROBED sequence=/ && !published {
           for(i=1;i<=NF;i++) if($i ~ /^sequence=[0-9]+$/) {
             n=$i; sub(/^sequence=/,"",n); if(n+0>withdrawn && withdrawn>0) fenced=1
           }
         }
         /MELANIA_NATIVE_INSTALLED_RECONNECT_BRIDGE_PUBLISHED / { published=1 }
         END { exit !(fenced && published) }
       ' "$report/serial.normalized.log" ||
      die 'No independently verified real reconnect and original retained client lifecycle'
    if [[ "$preview_scale_decision" == generic-display-xwayland-reconnect ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_GENERIC_X11_TOPOLOGY_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing original authenticated X11 lifecycle through real withdrawal and reconnect'
    fi
  fi
fi
if [[ -n "$observer" ]]; then
  if [[ "$ordinary_lock" == YES_DISPOSABLE_QEMU ]]; then
    if grep -Eq '^MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=[1-9][0-9]*$' "$report/serial.normalized.log"; then
      kill "$observer" 2>/dev/null || true
      wait "$observer" 2>/dev/null || true
      observer=
      die 'Ordinary lock guest failed; inspect serial evidence'
    fi
    wait "$observer" || die 'Ordinary lock host observer failed'
    observer=
    [[ "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_PIXELS_AND_KEYS_PASS=true' "$report/qmp-ordinary-lock.log")" == 1 ]] ||
      die 'Missing ordinary lock host evidence'
    if [[ "$preview_outputs" == 1 ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_ORIGINAL_OUTPUT_COUNT=1' "$report/serial.normalized.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_SINGLE_PROTECTED_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing independently verified original single protected output'
    fi
    case "$preview_scale_decision" in
      generic-display-lock-revert|generic-display-lock-active-revert|generic-display-single-lock-revert)
        [[ "$(cat "$report/ordinary-keyboard.txt")" == 'MELANIA_QEMU_ORDINARY_LOCK_HOST_VIRTIO_KEYBOARD=true' &&
           "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_ROOT_VIRTIO_KEYBOARD=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing real guest virtio keyboard verification'
        [[ "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_NEUTRAL_FIRST_READY=true' "$report/serial.normalized.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_NEUTRAL_RETRY_READY=true' "$report/serial.normalized.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_NATIVE_PROTECTED_KEYBOARD_NEUTRAL_RELEASE=true' "$report/serial.normalized.log")" == 2 &&
           "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_NEUTRAL_FIRST_VERIFIED=true' "$report/qmp-ordinary-lock.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_NEUTRAL_RETRY_VERIFIED=true' "$report/qmp-ordinary-lock.log")" == 1 ]] ||
          die 'Missing real clean neutral key receipt before each credential'
        ;;
    esac
    if [[ "$ordinary_s3" != YES_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_PROMPT_PIXELS_VERIFIED=true' "$report/qmp-ordinary-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_WRONG_INPUT_DELIVERED=true' "$report/qmp-ordinary-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_CORRECT_INPUT_DELIVERED=true' "$report/qmp-ordinary-lock.log")" == 1 ]] ||
        die 'Missing independently acknowledged host keyboard delivery'
    fi
    if [[ "$preview_scale_decision" == generic-display-lock-revert || "$preview_scale_decision" == generic-display-lock-active-revert ||
          "$preview_scale_decision" == generic-display-single-lock-revert || "$preview_scale_decision" == generic-display-*lock-s3-revert ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_LOCK_ROUNDTRIPS_VERIFIED=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing actual before/after PAM lock display roundtrips'
      if [[ "$preview_scale_decision" == generic-display-lock-active-revert ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_ACTIVE_DISPLAY_LOCK_ROLLBACK_VERIFIED=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing protection-priority actual rollback proof'
      fi
      if [[ "$preview_scale_decision" == generic-display-*lock-s3-revert ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_WAKE_STALE_REJECTED=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing protected S3 display channel and stale-catalog proof'
        if [[ "$preview_scale_decision" == generic-display-kept-lock-s3-revert ]]; then
          [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_SLEEP_VERIFIED=true' "$report/serial.normalized.log")" == 1 ]] || die 'Missing original kept-scale protected wake proof'
        fi
        if [[ "$preview_scale_decision" == generic-display-kept-raw*-lock-s3-revert ]]; then
          [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_RAW_SLEEP_VERIFIED=true' "$report/serial.normalized.log")" == 1 &&
             "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_KEPT_RAW_PIXELS=true' "$report/qmp-ordinary-lock.log")" == 1 ]] ||
            die 'Missing original kept-raw protected mode and pixel witness'
          if [[ "$preview_scale_decision" == generic-display-kept-raw-both-lock-s3-revert ]]; then
            [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_RAW_BOTH_SLEEP_VERIFIED=true' "$report/serial.normalized.log")" == 1 &&
               "$(grep -Fxc 'MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_KEPT_RAW_BOTH_PIXELS=true' "$report/qmp-ordinary-lock.log")" == 1 ]] ||
              die 'Missing both original kept raw protected modes and pixel witness'
          fi
        fi
        if [[ "$preview_scale_decision" == generic-display-xwayland-lock-s3-revert ]]; then
          [[ "$(grep -Fxc 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_X11_SLEEP_VERIFIED=true' "$report/serial.normalized.log")" == 1 ]] ||
            die 'Missing original X11 mapping and real pre/post protected sleep paint'
        fi
      fi
    fi
  elif [[ "$shell_startup" == YES_DISPOSABLE_QEMU ]]; then
    grep -Fqx 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_SESSION_PASS=true' "$report/serial.normalized.log" ||
      die 'Installed guest did not complete native shell startup'
    wait "$observer" || die 'Native shell first-frame host observer failed'
    observer=
    if [[ -n "$desktop_client" ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_HOST_PIXELS_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_CHILD_RETIRED=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing wallpaper host evidence or desktop-child retirement'
      if [[ "$desktop_pointer" == YES_DISPOSABLE_QEMU ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_HOST_CONTEXT_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_CONTEXT_SESSION_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing context menu capture or authenticated compositor receipt'
      elif [[ "$desktop_pointer" == START_DISPOSABLE_QEMU ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_HOST_POINTER_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_POINTER_SESSION_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing Start pointer capture or authenticated compositor receipt'
      elif [[ "$desktop_pointer" == START_SEARCH_DISPOSABLE_QEMU ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_HOST_SEARCH_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_SEARCH_SESSION_PASS=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing Start search capture or authenticated compositor receipt'
      elif [[ "$desktop_pointer" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
        [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_SETTINGS_HOST_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
           "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_SETTINGS_VISIBLE=true' "$report/serial.normalized.log")" == 1 ]] ||
          die 'Missing actual Settings capture or its authenticated compositor receipt'
      fi
    else
    [[ "$(grep -Ec '^MELANIA_QEMU_DM_NATIVE_SHELL_HOST_FIRST_PIXELS_PASS=true changed=[1-9][0-9]*$' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_SHELL_HOST_CLEANUP_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_OUT_OF_SCOPE_NATIVE_USER_BUS_REFUSED=true' "$report/serial.normalized.log")" == 1 ]] ||
      die 'Missing host first-frame, retirement, or out-of-scope D-Bus refusal'
    fi
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_SHELL_HOST_CLEANUP_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_OUT_OF_SCOPE_NATIVE_USER_BUS_REFUSED=true' "$report/serial.normalized.log")" == 1 ]] ||
      die 'Missing shell retirement or out-of-scope D-Bus refusal'
  elif [[ "$shell_startup" == AUTH_DISPOSABLE_QEMU ]]; then
    grep -Fqx 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_SESSION_PASS=true' "$report/serial.normalized.log" ||
      die 'Installed guest did not complete empty-desktop graphical lock'
    wait "$observer" || die 'Native empty shell host observer failed'
    observer=
    if [[ "$desktop_pointer" == START_LOCK_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_LOCK_HOST_PIXELS_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_START_LOCK_RETIRED=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing protected Start restore or retirement'
    fi
    if [[ -n "$desktop_client" ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_HOST_PIXELS_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_DESKTOP_CHILD_RETIRED=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing wallpaper host evidence or desktop-child retirement after lock'
    else
      [[ "$(grep -Ec '^MELANIA_QEMU_DM_NATIVE_SHELL_HOST_FIRST_PIXELS_PASS=true changed=[1-9][0-9]*$' "$report/qmp-installed-lock.log")" == 1 ]] ||
        die 'Missing exact empty-panel first-frame capture'
    fi
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_HOST_RESTORED_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_LIVE_LOCK_HOST_SHORTCUT_QMP_ACK=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_LIVE_LOCK_WRONG_INPUT_DELIVERED_TO_QMP=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_LIVE_LOCK_CORRECT_INPUT_DELIVERED_TO_QMP=true' "$report/qmp-installed-lock.log")" == 1 ]] ||
      die 'Missing empty desktop first frame, real shortcut, authentication or restored pixels'
  elif grep -Fqx 'MELANIA_QEMU_DM_GRAPHICAL_LOCK_SESSION_PASS=true' "$report/serial.normalized.log"; then
    wait "$observer" || die 'Graphical host observer failed; inspect QMP evidence'
    observer=
    [[ "$(grep -Fxc 'MELANIA_QEMU_LIVE_LOCK_HOST_CAPTURES_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_LIVE_LOCK_HOST_REAL_KEYS_PASS=true' "$report/qmp-installed-lock.log")" == 1 ]] ||
      die 'Missing host keyboard and both-head graphical proof'
    if [[ -n "$panel_client" ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_RETAINED_PANEL_HOST_BASELINE_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_RETAINED_PANEL_HOST_RESTORED_PASS=true' "$report/qmp-installed-lock.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_RETAINED_PANEL_CLEANUP_PASS=true' "$report/serial.normalized.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_OUT_OF_SCOPE_NATIVE_USER_BUS_REFUSED=true' "$report/serial.normalized.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_QEMU_DM_RETAINED_PANEL_NATIVE_USER_BUS_VERIFIED=true' "$report/serial.normalized.log")" == 1 ]] ||
        die 'Missing installed panel baseline, restored pixels, or clean retirement'
    fi
  else
    die 'Installed guest did not complete its graphical lock test'
  fi
fi
normalized="$report/serial.normalized.log"
proof=MELANIA_QEMU_INSTALLED_NATIVE_KMS_RETURNED=true
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  proof=MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true
  if [[ "$login_load" == startup-refusal ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact packaged startup refusal and fresh Labwc login observed'
  elif [[ "$login_load" == runtime-incomplete ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact installed runtime failure and fresh Labwc login observed'
  else
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
      die 'No authenticated native and Labwc sequence observed'
  fi
  if [[ "$login_load" == packaged-preview ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
      die 'Missing verified packaged preview and fresh Labwc lifecycle'
  fi
  if [[ "$login_load" == graphical-lock ]]; then
    if [[ "$shell_startup" == YES_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
        die 'No verified installed native shell lifecycle and authenticated Labwc report'
    elif [[ "$shell_startup" == AUTH_DISPOSABLE_QEMU ]]; then
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
        die 'No verified installed empty shell lock lifecycle and authenticated Labwc report'
    else
      [[ "$(grep -Fxc 'MELANIA_QEMU_DM_GRAPHICAL_LOCK_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
        die 'No verified installed lock/lifecycle and authenticated Labwc report'
    fi
  fi
  if [[ -n "$lock_support" ]]; then
    lock_sha="$(sha256sum < "$lock_support" | cut -d' ' -f1)"
    awk -v sha="$lock_sha" '
      $0=="MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_VERIFIED=" sha {a=NR; ac++}
      $0=="MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true" {b=NR; bc++}
      $0=="MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_PURGED=true" {c=NR; cc++}
      END {exit !(ac==1 && bc==1 && cc==1 && a<b && b<c)}
    ' "$normalized" || die 'No verified optional lock package lifecycle surrounding the authenticated logins'
  else
    ! grep -Fq 'MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_' "$normalized" ||
      die 'Unexpected lock package probe in ordinary login'
  fi
  if [[ "$login_load" == persistent ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true' "$normalized")" == 1 ]] ||
      die 'No authenticated persistent workload and quiet interval observed'
    if [[ -n "$idle_arm" ]]; then
      [[ "$(grep -Fxc "MELANIA_QEMU_DM_IDLE_ARM=$idle_arm" "$normalized")" == 1 ]] ||
        die 'Installed idle comparison arm was not confirmed by the guest'
    fi
  fi
  if [[ -n "$previous" ]]; then
    awk -v old="$previous_commit $previous_version" -v new="$source_sha $deb_version" '
      $0=="MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED=" old {before=NR; b++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_UPGRADE_VERIFIED=" new {upgrade=NR; u++}
      /^MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true$/ {login=NR; l++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_DOWNGRADE_VERIFIED=" old {down=NR; d++}
      /^MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true$/ {returned=NR; r++}
      END {exit !(b==1 && u==1 && l==1 && d==1 && r==1 &&
                  before<upgrade && upgrade<login && login<down && down<returned)}
    ' "$normalized" || die 'No ordered authenticated native package upgrade and downgrade observed'
  fi
fi
for marker in "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" \
              'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true' "$proof" \
              'MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0'; do
  [[ "$(grep -Fxc "$marker" "$normalized")" == 1 ]] || die "Missing exact guest evidence: $marker"
done
! grep -Eq '^MELANIA_QEMU_(INSTALLED_NATIVE_FAIL|DM_GUEST_FAIL|DM_SESSION_FAIL)=|Kernel panic' "$normalized" || die 'Guest failure marker present'
if [[ "$pacing" == YES_DISPOSABLE_QEMU ]]; then
  python3 "$root/scripts/verify-installed-qemu-pacing.py" "$normalized" > "$report/pacing.json" ||
    die 'No verified receipt timing for the installed workload'
elif grep -q '^MELANIA_NATIVE_COPIED_ACK_TRACE' "$normalized"; then
  die 'Unexpected installed pacing trace without opt-in'
fi
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_PACKAGE_RUNTIME_PASS=true'
