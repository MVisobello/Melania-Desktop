#!/usr/bin/env bash
# Sourced only by the disposable QEMU package guest, after ISO verification.
# The same signed lists/cache stay in use through download and dpkg. Never
# retry a dpkg transaction; only retry preparation from empty state.
apt_install_from_fresh_lists() (
  local scratch attempt rc arg local_deb=no
  for arg in "$@"; do
    case "$arg" in
      /*.deb) local_deb=yes ;;
      *.deb) printf '%s\n' 'Offline package input must be an absolute .deb path' >&2; exit 100 ;;
    esac
  done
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
      if [[ "$local_deb" == yes ]]; then
        # With --no-download, APT can skip local-file acquisition and hand
        # dpkg a relative archive basename. Keep the file method, but put
        # both the bounded preflight and the one transaction offline.
        unshare --net -- bash -c '
          timeout --signal=TERM --kill-after=5s 45s "$@" --download-only || exit "$?"
          printf "%s\n" "MELANIA_QEMU_APT_LOCAL_OFFLINE_PREFLIGHT=true"
          exec "$@"
        ' melania-apt-offline "${apt[@]}" -o Acquire::Retries=0 \
          -o Acquire::http::Timeout=5 -o Acquire::https::Timeout=5 install "$@" || rc=$?
      else
        "${apt[@]}" --no-download install "$@" || rc=$?
      fi
      exit "$rc"
    fi
    printf 'MELANIA_QEMU_APT_PREPARE_RETRY=%s/3\n' "$attempt" >&2
    if (( attempt < 3 )); then sleep "$((attempt * 2))"; fi
  done
  exit 100
)
