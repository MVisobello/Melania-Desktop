#!/usr/bin/env bash
# Repository packages only; this program is called by a disposable QEMU seed.
# The same signed lists/cache stay in use through download and dpkg. Never
# retry a dpkg transaction; only retry preparation from empty state.
apt_install_from_fresh_lists() (
  local scratch attempt rc
  scratch="$(mktemp -d -t melania-apt-XXXXXXXX)" || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  chmod 0755 "$scratch" || exit 1  # _apt may traverse; only root owns lists/cache.
  for attempt in 1 2 3; do
    mkdir -m 0755 -- "$scratch/lists-$attempt" "$scratch/archives-$attempt" || exit 1
    local -a apt=(
      apt-get -o APT::Update::Error-Mode=any
      -o Acquire::Retries=1
      -o Acquire::Check-Date=true -o Acquire::Check-Valid-Until=true
      -o Acquire::AllowInsecureRepositories=false -o Acquire::AllowWeakRepositories=false
      -o Acquire::AllowDowngradeToInsecureRepositories=false
      -o APT::Get::AllowUnauthenticated=false
      -o Acquire::http::No-Cache=true -o Acquire::https::No-Cache=true
      -o "Dir::State::lists=$scratch/lists-$attempt"
      -o "Dir::Cache::archives=$scratch/archives-$attempt"
      -o Dir::Cache::pkgcache= -o Dir::Cache::srcpkgcache=
    )
    if timeout --signal=TERM --kill-after=5s 120s "${apt[@]}" update &&
       timeout --signal=TERM --kill-after=5s 180s "${apt[@]}" --download-only install "$@"; then
      rc=0
      "${apt[@]}" --no-download install "$@" || rc=$?
      exit "$rc"
    fi
    printf 'MELANIA_QEMU_APT_PREPARE_RETRY=%s/3\n' "$attempt" >&2
    if (( attempt < 3 )); then sleep "$((attempt * 2))"; fi
  done
  exit 100
)

# One explicit policy for the host scheduler and guest admission. These
# are host ceilings, never deadlines passed into the compositor.
focused_qemu_phase_budget() {
  case "${1:-}" in
    --direct-gpu-only|--direct-shm-alt-boot|--native-xwayland-multihead|--native-xwayland-mixed)
      printf '%s\n' '1400 180' ;;
    --gtk-display-only|--gtk-display-secondary-only|--gtk-display-late-only|--gtk-display-idle-only|\
    --gtk-display-rearm-only|--gtk-display-repeat-only|--gtk-display-keep-followup-only|\
    --gtk-display-half-turn-only|--gtk-display-half-turn-keep-only|--gtk-display-half-turn-mixed-keep-only|\
    --gtk-display-half-turn-expiry-only|--gtk-display-half-turn-portrait-keep-only|--gtk-display-half-turn-portrait-expiry-only|\
    --preview-hot-unplug-only|--preview-survivor-only|--preview-survivor-mixed-only|\
    --preview-rotate-removed-only|--preview-survivor-left-150-only|\
    --persistent-shm-resize-only|--persistent-dma-resize-only|--native-xwayland-clipboard-only|\
    --prepared-vt-only|--idle-vt-only|--pending-vt-only|--direct-shm-idle-vt-only|\
    --gbm-shm-idle-vt-only|--dual-idle-vt-only)
      printf '%s\n' '1400 240' ;;
    --direct-shm-fractional|--bound-absolute-only)
      printf '%s\n' '1400 300' ;;
    --direct-shm-only)
      # SHM plus three finite standalone display-preview runs.
      printf '%s\n' '1400 420' ;;
    --retained-gpu-only|--dual-output-only)
      # Five/seven sequential proofs: keep the old 1200s workload ceiling.
      # A 900s boot ceiling keeps the combined watchdog within CI's 40min.
      printf '%s\n' '900 1200' ;;
    *) return 78 ;;
  esac
}

focused_signed_apt_main() {
  local vendor model pkg
  [[ "${MELANIA_QEMU_FOCUSED_SIGNED_APT:-}" == YES_DISPOSABLE_QEMU && $EUID == 0 ]] ||
    { echo 'Explicit focused disposable guest opt-in required' >&2; return 78; }
  vendor="$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)"
  model="$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
  [[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* || "$vendor $model" == *KVM* ]] ||
    { echo 'QEMU DMI required before focused package provisioning' >&2; return 78; }
  focused_qemu_phase_budget "${1:-}" >/dev/null ||
    { echo 'Unapproved focused package mode' >&2; return 78; }
  shift
  (( $# > 0 )) || return 78
  for pkg in "$@"; do
    [[ "$pkg" =~ ^[a-z0-9][a-z0-9+.-]*$ && "$pkg" != *.deb ]] ||
      { echo 'Focused package provisioning requires repository package names' >&2; return 78; }
  done
  export PATH=/usr/sbin:/usr/bin:/sbin:/bin
  export DEBIAN_FRONTEND=noninteractive
  apt_install_from_fresh_lists -y "$@"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  set -euo pipefail
  umask 077
  focused_signed_apt_main "$@"
fi
