#!/usr/bin/env bash
# Manual final physical hardware candidate only. This never changes the
# display manager, grants a permit, or makes itself the chosen session.
set -Eeuo pipefail
export PATH=/usr/bin:/bin
fail(){ printf 'Melania physical candidate: %s\n' "$*" >&2; exit 78; }
root=/usr/lib/melania-native-diagnostic
binary="$root/melania-native"
manifest="$root/PHYSICAL-CANDIDATE"
[[ "$EUID" != 0 && -n "${XDG_SESSION_ID:-}" && "$XDG_SESSION_ID" =~ ^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$ ]] ||
  fail 'Select an authenticated local Wayland test session manually.'
for path in "$binary" "$root/COMMIT" "$manifest"; do
  [[ -f "$path" && ! -L "$path" ]] || fail 'Missing installed candidate package.'
done
[[ "$(stat -c '%u:%a' "$binary")" == 0:755 &&
   "$(stat -c '%u:%a' "$root/COMMIT")" == 0:644 &&
   "$(stat -c '%u:%a' "$manifest")" == 0:644 ]] ||
  fail 'Untrusted candidate package ownership or permissions.'
commit="$(cat "$root/COMMIT")"
[[ "$commit" =~ ^[a-f0-9]{40}$ ]] || fail 'Invalid installed revision.'
expected="$(sha256sum "$binary" | cut -d' ' -f1)"
[[ "$(cat "$manifest")" == "$(printf 'commit=%s\nsha256=%s' "$commit" "$expected")" ]] ||
  fail 'Candidate revision or executable hash differs from its manifest.'
[[ "$(/usr/bin/python3 -I "$root/native-physical-permit.py" verify-package)" == "MELANIA_PHYSICAL_CANDIDATE_PACKAGE_VERIFIED=$commit" ]] ||
  fail 'The three exact physical candidate packages must be installed together.'
[[ -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]] ||
  fail 'Nested desktop and X11 sessions are not supported.'
export LIBSEAT_BACKEND=logind
session_id="$XDG_SESSION_ID"
verify_local_session() {
  local uid remote kind class active vt properties
  properties="$(timeout 4s /usr/bin/loginctl show-session "$session_id" -p User -p Remote -p Type -p Class -p Active -p VTNr)" || return 1
  uid="$(sed -n 's/^User=//p' <<< "$properties")"
  remote="$(sed -n 's/^Remote=//p' <<< "$properties")"
  kind="$(sed -n 's/^Type=//p' <<< "$properties")"
  class="$(sed -n 's/^Class=//p' <<< "$properties")"
  active="$(sed -n 's/^Active=//p' <<< "$properties")"
  vt="$(sed -n 's/^VTNr=//p' <<< "$properties")"
  [[ "$uid" == "$EUID" && "$remote" == no && "$kind" == wayland && "$class" == user &&
     "$active" == yes && "$vt" =~ ^[1-9][0-9]?$ &&
     "$(cat /sys/class/tty/tty0/active)" == "tty$vt" ]] || return 1
  printf '%s\n' "$vt"
}
vt="$(verify_local_session)" || fail 'This is not the active local Wayland VT.'
printf 'MELANIA_PHYSICAL_CANDIDATE_WAITING session=%s vt=%s commit=%s\n' "$session_id" "$vt" "$commit"
printf 'An administrator must explicitly authorize this boot and session with: sudo %s/native-physical-permit.py grant --session %s\n' "$root" "$session_id"
deadline=$((SECONDS+120))
while (( SECONDS < deadline )); do
  [[ "$(verify_local_session)" == "$vt" ]] || fail 'Session or active VT changed while waiting.'
  # This is read-only and refuses without an explicit valid root permit.
  if timeout --signal=TERM --kill-after=1s 15s "$binary" --inspect-native-physical-admission >/dev/null 2>&1; then
    [[ "$(verify_local_session)" == "$vt" ]] || fail 'Session changed before renderer acquisition.'
    [[ "$(/usr/bin/python3 -I "$root/native-physical-permit.py" verify-package)" == "MELANIA_PHYSICAL_CANDIDATE_PACKAGE_VERIFIED=$commit" ]] ||
      fail 'Candidate packages changed while awaiting permission.'
    [[ -c "/dev/tty$vt" && -r "/dev/tty$vt" ]] || fail 'Authenticated VT cannot be inherited by the candidate.'
    # Capture only this candidate session's own stdout/stderr; do not
    # read, overwrite or export unrelated system or user logs.
    state="${XDG_STATE_HOME:-$HOME/.local/state}/melania-physical-candidate"
    [[ "$state" == /* ]] || fail 'Candidate log directory must be absolute.'
    umask 077
    mkdir -p -- "$state"
    [[ -d "$state" && ! -L "$state" && "$(stat -c '%u' "$state")" == "$EUID" ]] ||
      fail 'Candidate log directory does not belong to this user.'
    log="$(mktemp "$state/session.$session_id.XXXXXXXX.log")" || fail 'Could not reserve unique candidate log.'
    printf 'MELANIA_PHYSICAL_CANDIDATE_LOG=%s\n' "$log"
    exec 0<"/dev/tty$vt"
    exec >"$log" 2>&1
    printf 'MELANIA_PHYSICAL_CANDIDATE_SESSION=%s commit=%s\n' "$session_id" "$commit"
    exec "$binary" --packaged-session-physical-candidate
  fi
  sleep 2
done
fail 'Physical permit was not supplied; return to your usual session.'
