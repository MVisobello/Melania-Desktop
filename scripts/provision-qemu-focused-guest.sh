#!/usr/bin/env bash
# Run only inside the disposable focused CI guest; no package setup on host.
set -euo pipefail

if (($# == 0)); then
  printf '%s\n' 'No focused guest packages specified' >&2
  exit 64
fi
for package in "$@"; do
  [[ "$package" =~ ^[a-z0-9][a-z0-9+.-]*$ ]] || exit 64
done

export DEBIAN_FRONTEND=noninteractive
apt_options=(
  -o Acquire::Retries=2
  -o Acquire::http::Timeout=15
  -o Acquire::https::Timeout=15
  -o Acquire::Languages=none
  -o DPkg::Lock::Timeout=30
  -o Dpkg::Use-Pty=0
)
for attempt in 1 2; do
  printf 'MELANIA_QEMU_FOCUSED_PROVISION_ATTEMPT=%s\n' "$attempt"
  phase=index
  if timeout --signal=TERM --kill-after=5s 140s apt-get "${apt_options[@]}" \
      -o APT::Update::Error-Mode=any update; then
    phase=install
    # apt download retries and socket/lock waits are bounded above. Do not
    # interrupt dpkg while configuring packages under slow TCG: the host's
    # existing wall-clock deadline still bounds the entire disposable VM.
    if apt-get "${apt_options[@]}" -y install "$@"; then
      phase=verify
      missing=0
      for package in "$@"; do
        if status="$(dpkg-query -W -f='${db:Status-Status}' "$package")" &&
           [[ "$status" == installed ]]; then
          continue
        fi
        printf 'MELANIA_QEMU_FOCUSED_PACKAGE_NOT_INSTALLED=%s\n' "$package" >&2
        missing=1
      done
      if ((missing == 0)); then
        printf 'MELANIA_QEMU_FOCUSED_PROVISION_READY=%s\n' "$attempt"
        exit 0
      fi
    fi
  fi
  printf 'MELANIA_QEMU_FOCUSED_PROVISION_REJECTED=%s phase=%s\n' "$attempt" "$phase" >&2
  if ((attempt == 1)); then
    # If an installer exited part-way through, let dpkg finish its own
    # transaction before asking apt to retry. Never bypass signature checks,
    # force overwrite a package or report an unfinished transaction as ready.
    if [[ "$phase" != index ]] && audit="$(dpkg --audit)" && [[ -n "$audit" ]]; then
      printf '%s\n' "$audit" >&2
      printf '%s\n' 'MELANIA_QEMU_FOCUSED_PROVISION_DPKG_RECOVERY=true'
      if ! dpkg --configure -a; then
        printf '%s\n' 'MELANIA_QEMU_NATIVE_FAIL=focused_guest_provisioning_dpkg_recovery' >&2
        exit 1
      fi
    fi
    sleep 3
  fi
done
printf '%s\n' 'MELANIA_QEMU_NATIVE_FAIL=focused_guest_provisioning' >&2
exit 1
