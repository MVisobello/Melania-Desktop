#!/usr/bin/env bash
# Repository packages only; this program is called by a disposable QEMU seed.
# The same signed lists/cache stay in use through download and dpkg. Never
# retry a dpkg transaction; refresh signed indices on each preparation attempt.
# Each action is bounded by the caller's existing 180-second preparation
# budget. The plan comes only from APT's solver using fresh signed indices and
# an empty cache (-qq emits URI records only). Never fetch those URIs ourselves.
focused_apt_archives() {
  local limit="$1"; shift
  timeout --signal=TERM --kill-after=5s "$limit" python3 - "$@" <<'PY_APT_ARCHIVES'
import hashlib
import os
from pathlib import Path
import re
import stat
import sys
from urllib.parse import urlsplit

action, plan_path, cache_path, carry_path = sys.argv[1:]
cache, carry = Path(cache_path), Path(carry_path)
max_files, max_bytes = 384, 512 * 1024 * 1024
row = re.compile(
    r"'(https?://[^\s']+)' ([a-zA-Z0-9][a-zA-Z0-9.+%_~-]*\.deb) "
    r"([1-9][0-9]{0,9}) SHA256:([0-9a-fA-F]{64})"
)
plan = {}
total = 0

def verify(path, size, digest):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            return (stat.S_ISREG(info.st_mode) and info.st_nlink == 1
                    and info.st_size == size
                    and hashlib.file_digest(stream, "sha256").hexdigest() == digest)
    except OSError:
        return False

def copy_checked(source, target, size, digest):
    # Copies are private until checked, then atomically published. Never
    # publish a symlink, a partially written file, or a failed digest.
    if not verify(source, size, digest):
        return False
    staged = target.parent / ".melania-apt-stage"
    try:
        fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as src, staged.open("xb") as out:
            os.fchmod(out.fileno(), 0o600)
            info = os.fstat(src.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size != size:
                return False
            remaining = size
            while remaining:
                block = src.read(min(1024 * 1024, remaining))
                if not block:
                    return False
                out.write(block)
                remaining -= len(block)
        if not verify(staged, size, digest):
            return False
        os.replace(staged, target)
        return True
    finally:
        staged.unlink(missing_ok=True)

try:
    with open(plan_path, "rb") as listing:
        while raw := listing.readline(4097):
            if len(raw) > 4096 or len(plan) >= max_files:
                raise ValueError("oversized SHA256 plan")
            match = row.fullmatch(raw.decode("ascii").rstrip("\n"))
            if not match:
                raise ValueError("malformed or non-SHA256 APT URI record")
            uri, name, size, digest = match.groups()
            parsed = urlsplit(uri)
            if not parsed.hostname or parsed.username is not None or parsed.fragment:
                raise ValueError("repository-only APT URI required")
            if len(name) > 255 or ".." in name or name in plan:
                raise ValueError("non-unique or invalid APT archive basename")
            size, digest = int(size), digest.lower()
            total += size
            if total > max_bytes:
                raise ValueError("oversized APT archive set")
            plan[name] = (size, digest)
    if action == "seed":
        reused = 0
        for name, (size, digest) in plan.items():
            reused += copy_checked(carry / name, cache / name, size, digest)
        if reused:
            print(f"MELANIA_QEMU_APT_REUSED_ARCHIVES={reused}")
    elif action == "save":
        # Bound the quarantine across all attempts, even when the latest
        # signed index selects a significantly different archive set.
        for saved in carry.iterdir():
            if saved.name not in plan or not verify(saved, *plan[saved.name]):
                saved.unlink()
        for name, (size, digest) in plan.items():
            if not (carry / name).exists():
                copy_checked(cache / name, carry / name, size, digest)
    elif action == "verify":
        if (any(item.name not in plan and item.name not in {"lock", "partial"}
                for item in cache.iterdir())
                or any(not verify(cache / name, *spec) for name, spec in plan.items())):
            raise ValueError("complete verified archive set not available")
    else:
        raise ValueError("unknown archive operation")
except (OSError, UnicodeError, ValueError) as error:
    sys.exit(f"Focused APT archive check failed: {error}")
PY_APT_ARCHIVES
}

apt_install_from_fresh_lists() (
  local scratch attempt rc started plan target
  local -a update_targets=()
  if [[ "${1:-}" == --skip-optional-dep11 ]]; then
    shift
    # AppStream catalogs/icons are not inputs to package authentication.
    # Do not request these optional targets in the denial VM only.
    for target in DEP-11 DEP-11-icons-small DEP-11-icons DEP-11-icons-hidpi \
                  DEP-11-icons-large DEP-11-icons-large-hidpi; do
      update_targets+=(-o "Acquire::IndexTargets::deb::${target}::DefaultEnabled=false")
    done
  fi
  scratch="$(mktemp -d -t melania-apt-XXXXXXXX)" || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  chmod 0755 "$scratch" || exit 1  # _apt may traverse; only root owns lists/cache.
  mkdir -m 0700 -- "$scratch/carry" || exit 1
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
    if timeout --signal=TERM --kill-after=5s 120s "${apt[@]}" "${update_targets[@]}" update; then
      # A single preparation budget, including the new local validation:
      # neither the package transfer nor the QEMU workload gets more time.
      started=$SECONDS
      plan="$scratch/plan-$attempt"
      remaining() { printf '%ss\n' "$((180 - SECONDS + started))"; }
      within_budget() { (( SECONDS - started < 180 )); }
      if LC_ALL=C timeout --signal=TERM --kill-after=5s "$(remaining)" \
           "${apt[@]}" -o Acquire::ForceHash=SHA256 -qq --print-uris --download-only install "$@" > "$plan" &&
         within_budget &&
         focused_apt_archives "$(remaining)" seed "$plan" "$scratch/archives-$attempt" "$scratch/carry" &&
         within_budget; then
        # Preserve a few seconds inside the same 180s budget to retain fully
        # completed downloads on timeout. No partial transfers are reused.
        if (( SECONDS - started < 170 )); then
          if timeout --signal=TERM --kill-after=5s "$((170 - SECONDS + started))s" \
               "${apt[@]}" --download-only install "$@" &&
             within_budget &&
             focused_apt_archives "$(remaining)" verify "$plan" "$scratch/archives-$attempt" "$scratch/carry"; then
            rc=0
            unshare --net -- "${apt[@]}" --no-download install "$@" || rc=$?
            exit "$rc"
          fi
        fi
        if (( attempt < 3 )) && within_budget; then
          focused_apt_archives "$(remaining)" save "$plan" "$scratch/archives-$attempt" "$scratch/carry" || true
        fi
      fi
    fi
    rm -rf -- "$scratch/lists-$attempt" "$scratch/archives-$attempt" "$scratch/plan-$attempt" || exit 1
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
  # One lock-only mode, with an exact package list and no caller additions.
  # The generic focused-runner schedule below is deliberately unchanged.
  if [[ "${1:-}" == --ordinary-lock-neutral-prompt-only ]]; then
    (( $# == 1 )) || return 78
    export PATH=/usr/sbin:/usr/bin:/sbin:/bin
    export DEBIAN_FRONTEND=noninteractive
    apt_install_from_fresh_lists -y seatd libinput10 libdrm2 libgbm1 libegl1 libgles2 \
      libgl1-mesa-dri libxkbcommon0 libwayland-client0 libwayland-server0
    return $?
  fi
  if [[ "${1:-}" == --ordinary-lock-neutral-denial-only ]]; then
    (( $# == 1 )) || return 78
    export PATH=/usr/sbin:/usr/bin:/sbin:/bin
    export DEBIAN_FRONTEND=noninteractive
    apt_install_from_fresh_lists --skip-optional-dep11 -y seatd libinput10 libdrm2 libgbm1 libegl1 libgles2 \
      libgl1-mesa-dri libxkbcommon0 libwayland-client0 libwayland-server0 acl gcc libc6-dev libpam0g-dev
    return $?
  fi
  if [[ "${1:-}" == --ordinary-lock-neutral-auth-restore-input-only ]]; then
    (( $# == 1 )) || return 78
    export PATH=/usr/sbin:/usr/bin:/sbin:/bin
    export DEBIAN_FRONTEND=noninteractive
    apt_install_from_fresh_lists -y seatd libinput10 libdrm2 libgbm1 libegl1 libgles2 \
      libgl1-mesa-dri libxkbcommon0 libwayland-client0 libwayland-server0 acl gcc libc6-dev libpam0g-dev \
      libcairo2 fonts-dejavu-core
    return $?
  fi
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
