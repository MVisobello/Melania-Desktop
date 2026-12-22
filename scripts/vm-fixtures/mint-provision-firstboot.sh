#!/usr/bin/env bash
# Executed only in the overlay of the named disposable Mint guest.
set -Eeuo pipefail
export LC_ALL=C
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
[[ "$(systemd-detect-virt --vm)" =~ ^(qemu|kvm)$ && "$(cat /etc/hostname)" = minttest ]] || exit 64
grep -qx 'ID=linuxmint' /etc/os-release
grep -Eq '^VERSION_ID="?22\.3"?$' /etc/os-release
[[ -c /dev/ttyS0 ]] || exit 64
stty -F /dev/ttyS0 -opost
receipt() { printf '%s\n' "$*" > /dev/ttyS0; }
log=/var/log/melania-qa-provision.log
on_error() {
  local rc="$1"
  # Host stops the disposable VM after either terminal failure marker.
  # Restore and verify before sending those markers, including on failure.
  if [[ "${trace_active:-0}" = 1 ]] && declare -F restore_stock_desktop >/dev/null; then
    restore_stock_desktop || receipt MINT_QA_GTK_TRACE_OVERLAY_RESTORE_FAILED=true
  fi
  if declare -F restore_qa_portal >/dev/null; then
    restore_qa_portal || receipt MINT_QA_PORTAL_HANDOFF_RESTORE_FAILED=true
  fi
  receipt "MINT_QA_PHASE=${phase:-initial} STATUS=$rc"
  receipt MINT_QA_FIRSTBOOT_FAILED
}
trap 'on_error "$?"' ERR
exec >"$log" 2>&1
phase=wait_media
disc=/dev/disk/by-label/MELANIA_MINT_QA
for i in $(seq 1 60); do [[ -b "$disc" ]] && break; sleep 2; done
test -b "$disc"
[[ "$(lsblk --noheadings --nodeps -o TYPE "$disc" | xargs)" = rom ]]
m=/mnt/melania-mint-qa-verified
install -d -m 0755 "$m"
mount -t iso9660 -o ro,nosuid,nodev,noexec "$disc" "$m"
phase=verify_media
(cd "$m" && sha256sum --strict -c MEDIA-MANIFEST)
phase=install_signed_dependencies
receipt MINT_QA_SIGNED_PACKAGE_STAGE_STARTED
# Running bash explicitly permits mounted scripts without enabling executables on media.
timeout --kill-after=20s 900 bash "$m/witnesses/stage-mint-validation-inputs.sh" --install "$m"
grep -Fxq 'MELANIA_MINT_PINNED_PACKAGES_INSTALLED_WITH_DEFAULT_UNCHANGED=true' "$log"
receipt MELANIA_MINT_PINNED_PACKAGES_INSTALLED_WITH_DEFAULT_UNCHANGED=true
# Record only version strings for these two known guest packages.
for runtime_pkg in libgtk-4-1 libglib2.0-0t64; do
  runtime_ver="$(dpkg-query -W -f='${Version}' -- "$runtime_pkg" 2>/dev/null || true)"
  if [[ "$runtime_ver" =~ ^[0-9][A-Za-z0-9.:+~_-]{0,80}$ ]]; then
    case "$runtime_pkg" in
      libgtk-4-1) receipt "MINT_QA_GTK_RUNTIME_VERSION=$runtime_ver" ;;
      libglib2.0-0t64) receipt "MINT_QA_GLIB_RUNTIME_VERSION=$runtime_ver" ;;
    esac
  fi
done
phase=register_test_entries
# The official guest and mounted witness files remain unchanged. Bind the
# verifier copy to the distinct package revisions in the pinned QA medium.
sealed="$m/witnesses/stock-mint-lightdm-sessions.sh"
printf '%s  %s\n' 7068eac608a329227542c137d56b2a21d7c4fe54ff96facc8f5cc6996bfc6d07 "$sealed" | sha256sum --strict -c
test "$(cat "$m/SOURCE-COMMIT")" = a9473b09e2d1c9092114c7bb60cd0c5c83a1e927
test "$(cat "$m/NATIVE-SOURCE-COMMIT")" = 78148c995a2f6aff943b1c8ac0d3132bcf6ba7c7
verify_work="$(mktemp -d /run/mint-qa-verifier.XXXXXX)"
test "$(stat -c '%u:%a' "$verify_work")" = 0:700
witness="$verify_work/stock-mint-lightdm-sessions.sh"
python3 - "$sealed" "$witness" <<'PYQA_VERIFY'
from pathlib import Path
import sys
a, b = map(Path, sys.argv[1:])
s = a.read_text()
old = '\\n'.join((
    'for package in melania-native-diagnostic melania-desktop-preview; do',
    '  [[ "$(dpkg-query -W -f=\'${db:Status-Status}\' "$package")" = installed &&',
    '     "$(cat "/usr/lib/$package/COMMIT")" = "$source_rev" ]] || fail incorrect_installed_packages',
    'done',
)).replace('\\n', '\n')
assert s.count(old) == 1
new = old.replace(
    '  [[ "$(dpkg-query',
    '  expected_rev="$source_rev"\n'
    '  if [[ "$package" = melania-native-diagnostic ]]; then expected_rev=78148c995a2f6aff943b1c8ac0d3132bcf6ba7c7; fi\n'
    '  [[ "$(dpkg-query',
).replace('= "$source_rev" ]]', '= "$expected_rev" ]]')
b.write_text(s.replace(old, new))
PYQA_VERIFY
chmod 0700 "$witness"
bash -n "$witness"
receipt MINT_QA_DISTINCT_PACKAGE_REVISIONS_PINNED=true
if ! bash "$witness" setup "$m/witnesses"; then
  for reason in incorrect_installed_packages unexpected_witness_source witness_digest_mismatch preexisting_fixture unexpected_autologin; do
    if grep -Fxq "MINT_LIGHTDM_TEST_FAIL=$reason" "$log"; then receipt "MINT_QA_REGISTER_FAILURE=$reason"; break; fi
  done
  false
fi
grep -Fxq 'MINT_LIGHTDM_TEST_ENTRIES_READY_NO_DEFAULT_CHANGE=true' "$log"
receipt MINT_LIGHTDM_TEST_ENTRIES_READY_NO_DEFAULT_CHANGE=true
# At most a greeter is active; a real user's session would prohibit a restart.
for sid in $(loginctl list-sessions --no-legend --no-pager | awk '{print $1}'); do
  test "$(loginctl show-session "$sid" -p Class --value)" != user
done
# Add one wait-status receipt to the sealed QA witness copy only. Neither
# the installed compositor nor the real PAM/LightDM entry is modified.
# This is a throwaway overlay only, never the stock disk or a distributed .deb.
# Verify the unmodified package and both byte hashes, then swap only its
# desktop executable for the build with fixed phase receipts.
phase=prepare_gtk_trace_overlay
trace=/usr/local/libexec/melania-mint-gtk-trace-input
stock=/usr/lib/melania-desktop-preview/target/debug/melania-desktop-surface
stock_sha=2ce358334b260455c98c4ade13b33fa22a86acbcf163ce6e15f0f90bc0f181b9
trace_sha=ce3ebc77815b735ba1be4cdb16c2591b54ead1ea474726ba6ea7cdd152837418
[[ -f "$trace" && ! -L "$trace" && "$(stat -c '%u:%a' "$trace")" = 0:600 ]]
[[ -f "$stock" && ! -L "$stock" && "$(stat -c '%u:%a' "$stock")" = 0:755 ]]
[[ "$(dpkg-query -S -- "$stock")" = "melania-desktop-preview: $stock" ]]
printf '%s  %s\n' "$trace_sha" "$trace" "$stock_sha" "$stock" | sha256sum --strict -c
trace_work="$(mktemp -d /run/mint-qa-gtk-trace.XXXXXX)"
test "$(stat -c '%u:%a' "$trace_work")" = 0:700
install -m 0600 -- "$stock" "$trace_work/original"
replace_trace_binary() {
  local source="$1" digest="$2" tmp
  tmp="$(mktemp "${stock%/*}/.qa-desktop.XXXXXX")" || return 1
  if ! install -m 0755 -- "$source" "$tmp" ||
     ! printf '%s  %s\n' "$digest" "$tmp" | sha256sum --strict -c >/dev/null ||
     ! mv -Tf -- "$tmp" "$stock"; then
    rm -f -- "$tmp"
    return 1
  fi
}
trace_active=1
restore_stock_desktop() {
  [[ "$trace_active" = 1 ]] || return 0
  replace_trace_binary "$trace_work/original" "$stock_sha" || return 1
  trace_active=0
  rm -f -- "$trace_work/original" "$trace"
  rmdir -- "$trace_work"
  receipt MINT_QA_GTK_TRACE_OVERLAY_RESTORED=true
}
trap 'restore_stock_desktop || receipt MINT_QA_GTK_TRACE_OVERLAY_RESTORE_FAILED=true' EXIT
replace_trace_binary "$trace" "$trace_sha"
receipt MINT_QA_GTK_TRACE_OVERLAY_INSTALLED=true
phase=instrument_disposable_witness
qa_payload=/mnt/melania-native-package
qa_child="$qa_payload/login-packaged-preview-session.sh"
qa_master="$m/witnesses/login-packaged-preview-session.sh"
if [[ -f "$qa_child" && ! -L "$qa_child" &&
      "$(stat -c '%u:%a' "$qa_child")" = 0:755 &&
      -f "$qa_master" && ! -L "$qa_master" ]] &&
   cmp -s -- "$qa_child" "$qa_master"; then
  qa_tmp="$(mktemp "$qa_payload/.status-witness.XXXXXX")"
  python3 - "$qa_child" "$qa_tmp" <<'PYQA'
import sys
from pathlib import Path
src, target = map(Path, sys.argv[1:])
old = '  kill -0 "$child" || fail installed_packaged_compositor_exited\n'
new = """  if ! kill -0 "$child" 2>/dev/null; then
    observed_status=0
    wait "$child" || observed_status=$?
    printf 'MELANIA_VM_NATIVE_CHILD_STATUS=%d\\n' "$observed_status" >> "$work/render.log"
    fail installed_packaged_compositor_exited
  fi
"""
text = src.read_text()
if text.count(old) != 1:
    raise SystemExit("sealed witness has unexpected wait path")
target.write_text(text.replace(old, new))
PYQA
  bash -n "$qa_tmp"
  chmod 0755 "$qa_tmp"
  mv -fT -- "$qa_tmp" "$qa_child"
  receipt MINT_QA_DIAG_CHILD_WAIT_INSTALLED=true
else
  receipt MINT_QA_DIAG_CHILD_WAIT_INSTALLED=false
fi
# Only diagnostics for this disposable guest: preserve the phase baseline.
# The gate still requires the regular session witness and active VT.
lightdm_log=/var/log/lightdm/lightdm.log
lightdm_epoch=''
lightdm_offset=0
declare -A lightdm_emitted=()
lightdm_baseline() {
  local snap
  lightdm_epoch=''
  lightdm_offset=0
  lightdm_emitted=()
  snap="$(stat -Lc '%d:%i %s' -- "$lightdm_log" 2>/dev/null)" || return 0
  [[ "$snap" =~ ^([0-9]+:[0-9]+)\ ([0-9]+)$ ]] || return 0
  lightdm_epoch="${BASH_REMATCH[1]}"
  lightdm_offset="${BASH_REMATCH[2]}"
}
lightdm_phase_diag() {
  local mode="$1" fd snap kind shell_pid="$BASHPID"
  if [[ -z "$lightdm_epoch" ]]; then
    kind=baseline_unavailable
  elif ! { exec {fd}<"$lightdm_log"; } 2>/dev/null; then
    kind=log_unavailable
  else
    snap="$(stat -Lc '%d:%i %s' -- "/proc/$shell_pid/fd/$fd" 2>/dev/null)" || snap=''
    if [[ ! "$snap" =~ ^([0-9]+:[0-9]+)\ ([0-9]+)$ ]] ||
       [[ "${BASH_REMATCH[1]}" != "$lightdm_epoch" ]] ||
       (( BASH_REMATCH[2] < lightdm_offset )); then
      kind=epoch_lost
    else
      while IFS= read -r kind; do
        case "$kind" in
          auth_success|auth_nonzero|launch_requested|launch_failed|session_exit)
            if [[ -z "${lightdm_emitted[$kind]:-}" ]]; then
              lightdm_emitted[$kind]=yes
              receipt "MINT_QA_DIAG_LIGHTDM_PHASE=$mode:$kind"
            fi
            ;;
        esac
      done < <(tail -c "+$((lightdm_offset + 1))" <&"$fd" |
        LC_ALL=C awk '
          /Authentication complete with return value 0: Success/ {print "auth_success"}
          /Authentication complete with return value [1-9]/ {print "auth_nonzero"}
          /Starting session using/ {print "launch_requested"}
          /Failed to start session/ {print "launch_failed"}
          /Session exited with return value/ {print "session_exit"}
        ' )
      kind=''
    fi
    exec {fd}<&-
  fi
  if [[ -n "$kind" && -z "${lightdm_emitted[$kind]:-}" ]]; then
    lightdm_emitted[$kind]=yes
    receipt "MINT_QA_DIAG_LIGHTDM_PHASE=$mode:$kind"
  fi
}
# The previous stock run is the control. Only the dedicated Mint QA account
# gets one GTK portal unit drop-in for the treatment. Keep default/PAM intact.
portal_marker=/run/melania-mint-qa-portal-handoff-enabled
portal_pre=/run/melania-mint-qa-portal-preflight.sh
portal_dropin= portal_uid= portal_marker_created=0 portal_dropin_created=0 portal_pre_created=0
restore_qa_portal() {
  local runtime="/run/user/$portal_uid" ok=1
  if [[ "$portal_marker_created" = 1 ]]; then
    if rm -f -- "$portal_marker"; then portal_marker_created=0
    else receipt MINT_QA_PORTAL_CLEANUP=marker_failed; ok=0; fi
  fi
  if [[ "$portal_dropin_created" = 1 ]]; then
    if runuser -u mintqa -- rm -f -- "$portal_dropin"; then
      receipt MINT_QA_PORTAL_CLEANUP=dropin_removed
    else receipt MINT_QA_PORTAL_CLEANUP=dropin_failed; ok=0; fi
    if [[ -d "$runtime" && "$(stat -c %u -- "$runtime" 2>/dev/null)" = "$portal_uid" ]]; then
      if runuser -u mintqa -- rm -f -- "$runtime/melania-mint-qa-portal-display.env"; then
        receipt MINT_QA_PORTAL_CLEANUP=env_removed
      elif [[ -e "$runtime/melania-mint-qa-portal-display.env" || -L "$runtime/melania-mint-qa-portal-display.env" ]]; then
        receipt MINT_QA_PORTAL_CLEANUP=env_failed; ok=0
      fi
      if [[ -S "$runtime/bus" ]] && systemctl is-active --quiet "user@$portal_uid.service"; then
        if timeout --kill-after=1s 3s runuser -u mintqa -- env XDG_RUNTIME_DIR="$runtime" DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" systemctl --user daemon-reload; then
          receipt MINT_QA_PORTAL_CLEANUP=reloaded
        elif [[ -S "$runtime/bus" ]] && systemctl is-active --quiet "user@$portal_uid.service"; then
          receipt MINT_QA_PORTAL_CLEANUP=reload_failed; ok=0
        else
          receipt MINT_QA_PORTAL_CLEANUP=manager_retired
        fi
      else
        receipt MINT_QA_PORTAL_CLEANUP=manager_retired
      fi
    fi
    if [[ "$ok" = 1 ]]; then portal_dropin_created=0; fi
  fi
  if [[ "$portal_pre_created" = 1 ]]; then
    if rm -f -- "$portal_pre"; then portal_pre_created=0
    else receipt MINT_QA_PORTAL_CLEANUP=pre_helper_failed; ok=0; fi
  fi
  if [[ "$ok" = 1 ]]; then receipt MINT_QA_PORTAL_HANDOFF_RESTORED=true; else return 1; fi
}
phase=prepare_qa_portal_handoff
portal_uid="$(id -u mintqa)"
[[ "$portal_uid" =~ ^[1-9][0-9]{0,8}$ ]]
[[ "$(getent passwd mintqa | cut -d: -f6)" = /home/mintqa && "$(stat -c %u /home/mintqa)" = "$portal_uid" ]]
[[ -f /usr/lib/systemd/user/xdg-desktop-portal-gtk.service || -f /lib/systemd/user/xdg-desktop-portal-gtk.service ]]
test ! -e "/run/user/$portal_uid/bus"
portal_dir=/home/mintqa/.config/systemd/user/xdg-desktop-portal-gtk.service.d
portal_dropin="$portal_dir/91-melania-mint-qa-handoff.conf"
runuser -u mintqa -- install -d -m 0700 -- "$portal_dir"
# Runs as the same QA user immediately before the untouched Gtk backend.
# No environment data is printed. The helper is deliberately non-gating.
( set -o noclobber; umask 022; cat > "$portal_pre" <<'QA_PORTAL_PRE'
#!/usr/bin/env bash
d="${WAYLAND_DISPLAY:-}"
rt="${XDG_RUNTIME_DIR:-}"
# Bounded VM-only readiness control, under the same dedicated user.
uid="$(id -u)"
marker=/run/melania-mint-qa-portal-handoff-enabled
handoff_ready() {
  local f line socket
  [[ "$(id -un)" = mintqa && "$rt" = "/run/user/$uid" &&
     -d "$rt" && ! -L "$rt" && "$(stat -c %u -- "$rt" 2>/dev/null)" = "$uid" &&
     -f "$marker" && ! -L "$marker" &&
     "$(stat -c '%u:%a' -- "$marker" 2>/dev/null)" = 0:644 ]] || return 1
  grep -Fxq -- mint-qa-only "$marker" || return 1
  f="$rt/melania-mint-qa-portal-display.env"
  [[ -f "$f" && ! -L "$f" &&
     "$(stat -c '%u:%a:%s' -- "$f" 2>/dev/null)" = "$uid:600:38" ]] || return 1
  IFS= read -r line < "$f" || return 1
  [[ "$line" =~ ^WAYLAND_DISPLAY=melania-native-seat-[1-8]$ ]] || return 1
  socket="$rt/${line#WAYLAND_DISPLAY=}"
  [[ -S "$socket" && ! -L "$socket" &&
     "$(stat -c %u -- "$socket" 2>/dev/null)" = "$uid" ]]
}
wait_result=timed_out
for ((i=0;i<60;i++)); do
  if handoff_ready; then wait_result=handoff_ready; break; fi
  sleep 0.2
done
printf 'MINT_QA_PORTAL_PRE_WAIT=%s\n' "$wait_result"
# Keep the original diagnostic for this ExecStartPre process. The vendor
# ExecStart gets its own EnvironmentFile read by systemd.
result=runtime_unverified
if [[ "$rt" = "/run/user/$(id -u)" && -d "$rt" ]]; then
  f="$rt/melania-mint-qa-portal-display.env"
  if [[ ! -f "$f" || -L "$f" ]]; then result=before_handoff
  elif [[ -z "$d" ]]; then result=handoff_not_received
  elif [[ "$d" =~ ^melania-native-seat-[1-8]$ ]] &&
       grep -Fxq -- "WAYLAND_DISPLAY=$d" "$f" &&
       [[ -S "$rt/$d" && "$(stat -c '%u' -- "$rt/$d" 2>/dev/null)" = "$(id -u)" ]]; then
    result=handoff_received
  else result=handoff_mismatch
  fi
fi
printf 'MINT_QA_PORTAL_PRE_DISPLAY=%s\n' "$result"
exit 0
QA_PORTAL_PRE
)
portal_pre_created=1
runuser -u mintqa -- bash -c 'set -o noclobber; umask 077; printf "%s\n" "[Service]" "EnvironmentFile=-%t/melania-mint-qa-portal-display.env" "ExecStartPre=-/usr/bin/bash /run/melania-mint-qa-portal-preflight.sh" > "$1"' bash "$portal_dropin"
portal_dropin_created=1
( set -o noclobber; umask 022; printf '%s\n' mint-qa-only > "$portal_marker" )
portal_marker_created=1
receipt MINT_QA_PORTAL_HANDOFF_ENABLED=true
phase=refresh_unused_greeter
systemctl restart lightdm.service
for i in $(seq 1 75); do
  if pgrep -x slick-greeter >/dev/null && systemctl is-active --quiet lightdm.service; then
    lightdm_baseline
    receipt MINT_QA_FIRSTBOOT_COMPLETE
    break
  fi
  sleep 2
done
pgrep -x slick-greeter >/dev/null
systemctl is-active --quiet lightdm.service

# The witness runs as the normal session user. The root observer only
# checks receipts and whether logind has retired each session.
user=mintqa
seen() {
  runuser -u "$user" -- grep -Fxq -- "$2" "/run/melania-native-login/user/$1.log" 2>/dev/null
}
# Query only the desktop's documented bus name in the disposable account.
# Status is reduced to fixed classifications; no UID, PID or bus data is exported.
# Capture state while registration is live, not after the native witness
# has shut down the process on timeout. Probe only observed PIDs and one
# known bus name, never trace messages or modify bus ownership.
# Read-only comparison while the disposable desktop is still registering.
# Values stay in the guest; only fixed outcomes reach the host.
observed_display_context=''
report_display_context() {
  local result="$1"
  if [[ "$result" != "$observed_display_context" ]]; then
    observed_display_context="$result"
    receipt "MINT_QA_DIAG_GTK_DISPLAY_CONTEXT=$result"
  fi
}
classify_display_context() {
  local manager="$1" display="$2"
  if [[ -z "$manager" ]]; then printf '%s' manager_missing
  elif [[ "$manager" = "$display" ]]; then printf '%s' manager_matches
  else printf '%s' manager_differs
  fi
}
desktop_display_context() {
  local pid="$1" uid="$2" runtime="/run/user/$2" display meta result owner
  if ! display="$(runuser -u "$user" -- env LC_ALL=C grep -azm1 '^WAYLAND_DISPLAY=' "/proc/$pid/environ" 2>/dev/null | tr -d '\000')"; then
    report_display_context child_display_unavailable
    return 0
  fi
  display="${display#WAYLAND_DISPLAY=}"
  if [[ ! "$display" =~ ^wayland-[0-9]{1,6}$ ]]; then report_display_context child_display_unrecognized; return 0; fi
  if [[ ! -S "$runtime/$display" ]]; then report_display_context child_socket_missing; return 0; fi
  owner="$(stat -c '%u' -- "$runtime/$display" 2>/dev/null || true)"
  if [[ "$owner" != "$uid" ]]; then report_display_context child_socket_owner_unverified; return 0; fi
  if meta="$(timeout 2s runuser -u "$user" -- env LC_ALL=C XDG_RUNTIME_DIR="$runtime" DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" systemctl --user show-environment 2>/dev/null |
      LC_ALL=C awk 'index($0,"WAYLAND_DISPLAY=")==1 {print substr($0,17)}')"; then
    result="$(classify_display_context "$meta" "$display")"
  else
    result=manager_unavailable
  fi
  report_display_context "$result"
}
observed_bus_class=''
desktop_activation_diag() {
  local render="$1" pid uid owner match
  local target=/usr/lib/melania-desktop-preview/target/debug/melania-desktop-surface
  uid="$(id -u "$user")"
  [[ "$uid" =~ ^[1-9][0-9]{0,8}$ && -S "/run/user/$uid/bus" ]] || return 0
  pid="$(runuser -u "$user" -- sed -nE 's/^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID=([1-9][0-9]{0,8})$/\1/p' "$render" 2>/dev/null | tail -n 1 || true)"
  # Identify /proc entries as the same user as the diagnostic child.
  # Keep the independent exact executable and credential guard below.
  if [[ ! "$pid" =~ ^[1-9][0-9]{0,8}$ ||
        "$(runuser -u "$user" -- readlink -- "/proc/$pid/exe" 2>/dev/null || true)" != "$target" ]]; then
    match="$(runuser -u "$user" -- bash -c '
      for exe in /proc/[0-9]*/exe; do
        if [[ "$(readlink -- "$exe" 2>/dev/null)" = "$1" ]]; then
          path=${exe%/exe}; printf "%s\n" "${path##*/}"
        fi
      done
      exit 0
    ' bash "$target" 2>/dev/null || true)"
    pid="$match"
  fi
  if [[ ! "$pid" =~ ^[1-9][0-9]{0,8}$ ||
        "$(runuser -u "$user" -- readlink -- "/proc/$pid/exe" 2>/dev/null || true)" != "$target" ]] ||
      ! grep -Eq "^Uid:[[:space:]]+$uid[[:space:]]+$uid[[:space:]]+" "/proc/$pid/status" 2>/dev/null; then
    if runuser -u "$user" -- grep -Fxq MELANIA_QA_GTK_REGISTER_BEGIN "$render" 2>/dev/null; then
      report_display_context child_identity_unverified
    fi
    return 0
  fi
  desktop_display_context "$pid" "$uid"
  local -a call=(runuser -u "$user" -- busctl --address="unix:path=/run/user/$uid/bus"
    --timeout=2s call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus)
  owner="$("${call[@]}" GetConnectionUnixProcessID s org.melaniadesktop.Desktop 2>/dev/null || true)"
  local bus_class
  if [[ "$owner" = "u $pid" ]]; then
    bus_class=desktop_child
  elif [[ "$owner" =~ ^u[[:space:]][1-9][0-9]{0,8}$ ]]; then
    bus_class=other_process
  elif [[ "$("${call[@]}" NameHasOwner s org.melaniadesktop.Desktop 2>/dev/null || true)" = "b false" ]]; then
    bus_class=no_owner
  else
    bus_class=unavailable
  fi
  if [[ "$bus_class" != "$observed_bus_class" ]]; then
    observed_bus_class="$bus_class"
    receipt MINT_QA_DIAG_DESKTOP_EXECUTABLE_CONFIRMED=true
    receipt "MINT_QA_DIAG_GAPPLICATION_OWNER=$bus_class"
  fi
}

declare -A portal_last=()
# Exact journal patterns are converted to fixed categories within the disposable
# guest; no raw journal, process arguments, session IDs, or display variables.
portal_reason() {
  local data="$1"
  LC_ALL=C grep -Eqi 'cannot open display|could not open display|unable to open display|failed to open display|failed to connect to (the )?(wayland|x11|x server|display)|gdk[^:]*:.*display' <<< "$data" && { printf '%s' display_unavailable; return 0; }
  LC_ALL=C grep -Eqi 'ConditionEnvironment=|condition.*not met|condition.*failed' <<< "$data" && { printf '%s' condition_unmet; return 0; }
  LC_ALL=C grep -Eqi 'not a directory|No such file or directory|Failed to execute' <<< "$data" && { printf '%s' missing_path_or_executable; return 0; }
  LC_ALL=C grep -Eqi 'Could not connect.*session bus|Failed to connect.*session bus|GDBus.Error:org.freedesktop.DBus.Error.(NoReply|ServiceUnknown)|Failed to bind to (the )?(session|bus)' <<< "$data" && { printf '%s' session_bus_error; return 0; }
  LC_ALL=C grep -Eqi 'Timed out|timed out|timeout' <<< "$data" && { printf '%s' timeout; return 0; }
  LC_ALL=C grep -Eqi 'permission denied|access denied' <<< "$data" && { printf '%s' permission_denied; return 0; }
  printf '%s' unclassified
}
portal_diag() {
  local uid signature state unit properties result status observed reason
  local -a scope
  uid="$(id -u "$user")"
  [[ "$uid" =~ ^[1-9][0-9]{0,8}$ && -S "/run/user/$uid/bus" ]] || return 0
  scope=(runuser -u "$user" -- env LC_ALL=C XDG_RUNTIME_DIR="/run/user/$uid" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus")
  for signature in portal gtk xapp; do
    case "$signature" in
      portal) unit=xdg-desktop-portal.service ;;
      gtk) unit=xdg-desktop-portal-gtk.service ;;
      xapp) unit=xdg-desktop-portal-xapp.service ;;
    esac
    properties="$(timeout 2s "${scope[@]}" systemctl --user show --property=ActiveState --property=Result --property=ExecMainStatus -- "$unit" 2>/dev/null || true)"
    state="$(sed -n 's/^ActiveState=//p' <<< "$properties")"
    result="$(sed -n 's/^Result=//p' <<< "$properties")"
    status="$(sed -n 's/^ExecMainStatus=//p' <<< "$properties")"
    case "$state" in active|activating|inactive|deactivating|failed|reloading|maintenance) ;; *) state=unavailable ;; esac
    case "$result" in success|exit-code|signal|core-dump|timeout|watchdog|start-limit-hit|resources|protocol|oom-kill) ;; *) result=unavailable ;; esac
    [[ "$status" =~ ^[0-9]{1,3}$ ]] || status=unavailable
    observed="$state:$result:$status"
    if [[ "$signature" = gtk ]]; then
      local token
      while IFS= read -r token; do
        if [[ -z "${portal_last[$token]:-}" ]]; then
          portal_last["$token"]=emitted
          receipt "$token"
        fi
      done < <(timeout 3s "${scope[@]}" journalctl --user --no-pager -o cat -n 40 --user-unit="$unit" 2>/dev/null |
        grep -Ex 'MINT_QA_PORTAL_PRE_DISPLAY=(runtime_unverified|before_handoff|handoff_not_received|handoff_received|handoff_mismatch)|MINT_QA_PORTAL_PRE_WAIT=(handoff_ready|timed_out)' || true)
    fi
    if [[ "${portal_last[$signature]:-}" != "$observed" ]]; then
      portal_last["$signature"]="$observed"
      receipt "MINT_QA_DIAG_PORTAL_RESULT=$signature:$observed"
      if [[ "$state" = failed ]]; then
        reason="$(timeout 3s "${scope[@]}" journalctl --user --no-pager -o cat -n 25 --user-unit="$unit" 2>/dev/null | portal_reason "$(cat)" || true)"
        case "$reason" in display_unavailable|condition_unmet|missing_path_or_executable|session_bus_error|timeout|permission_denied|unclassified) ;; *) reason=unclassified ;; esac
        receipt "MINT_QA_DIAG_PORTAL_REASON=$signature:$reason"
      fi
    fi
  done
}

diag() {
  # Only emit fixed phase labels and known enum values. Never copy the
  # greeter log, credentials, command lines or user content to the host.
  local mode="$1" sid kind service active failure state
  state=none
  while read -r sid _; do
    [[ "$sid" =~ ^[A-Za-z0-9]+$ ]] || continue
    [[ "$(loginctl show-session "$sid" -p Name --value)" = "$user" ]] || continue
    [[ "$(loginctl show-session "$sid" -p Class --value)" = user ]] || continue
    kind="$(loginctl show-session "$sid" -p Type --value)"
    service="$(loginctl show-session "$sid" -p Service --value)"
    active="$(loginctl show-session "$sid" -p Active --value)"
    [[ "$kind" =~ ^(x11|wayland|tty|unspecified)$ ]] || kind=other
    [[ "$service" = lightdm ]] || service=other
    [[ "$active" = yes ]] || active=no
    state="$service:$kind:$active"
  done < <(loginctl list-sessions --no-legend --no-pager)
  receipt "MINT_QA_DIAG_SESSION=$mode:$state"
  lightdm_phase_diag "$mode"
  local base=/run/melania-native-login/user
  failure="$(runuser -u "$user" -- grep -m1 -E '^MELANIA_QEMU_DM_SESSION_FAIL=[a-zA-Z0-9_]+$' "$base/$mode.log" 2>/dev/null || true)"
  if [[ "$failure" =~ ^MELANIA_QEMU_DM_SESSION_FAIL=[a-zA-Z0-9_]+$ ]]; then
    receipt "$failure"
  fi
  if runuser -u "$user" -- grep -Eq '^MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=(native|labwc) uid=[0-9]+ id=[A-Za-z0-9]+ vt=[1-9][0-9]*$' "$base/$mode.log" 2>/dev/null; then
    receipt "MINT_QA_DIAG_ENTRY_PAM_AND_VT_VALIDATED=$mode"
  fi
  for bit in MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID MELANIA_NATIVE_DESKTOP_BOOTSTRAP_KERNEL_PEER MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME MELANIA_PACKAGED_X11_READY MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET MELANIA_NATIVE_LIBSEAT_DRM_RELEASED; do
    if runuser -u "$user" -- grep -q "^$bit=" "$base/render.log" 2>/dev/null; then receipt "MINT_QA_DIAG_RUNTIME_STEP=$bit"; fi
  done
  if [[ "$mode" = native ]] &&
      LC_ALL=C grep -aFq -- MELANIA_QA_DESKTOP_LAYER_REQUEST /usr/lib/melania-native-diagnostic/melania-native; then
    receipt MINT_QA_DIAG_RENDERER_TRACE_PRESENT=true
  fi
  local stage
  if [[ "$mode" = native ]]; then
    portal_diag
    # Export bounded fixed tokens only; preserve order and repeated round trips.
    local protocol_receipts
    protocol_receipts="$(runuser -u "$user" -- grep -E '^MELANIA_QA_DBUS_(BEGIN|REPLY|ERROR)_(BROKER_REQUEST_NAME|BROKER_GET_ID|BROKER_START_PORTAL_GTK|BROKER_START_PORTAL_XAPP|BROKER_START_PORTAL|BROKER_START_GNOME|BROKER_START_XFCE|BROKER_START_OTHER|BROKER_OWNER_PORTAL|BROKER_OWNER_GNOME|BROKER_OWNER_XFCE|BROKER_OWNER_OTHER|GNOME_SESSION|XFCE_SESSION|PORTAL_DESKTOP|PORTAL_GTK_BACKEND)$' "$base/render.log" 2>/dev/null | tail -n 48 || true)"
    if [[ -n "$protocol_receipts" && "$protocol_receipts" != "${last_protocol_receipts:-}" ]]; then
      last_protocol_receipts="$protocol_receipts"
      receipt MINT_QA_DIAG_GTK_BUS_SNAPSHOT_BEGIN
      while IFS= read -r stage; do
        if [[ -n "$stage" ]]; then receipt "MINT_QA_DIAG_GTK_BUS=${stage#MELANIA_QA_DBUS_}"; fi
      done <<< "$protocol_receipts"
      receipt MINT_QA_DIAG_GTK_BUS_SNAPSHOT_END
    fi
  fi
  for stage in BUS_OPEN_BEGIN BUS_OPEN_FAILED BUS_OPEN_FINISHED INIT_BEGIN INIT_FAILED INIT_FINISHED REGISTER_BEGIN REGISTER_FAILED REGISTER_FINISHED RUN_BEGIN STARTUP ACTIVATE THEMES_READY LAYER_SUPPORTED LAYER_UNSUPPORTED WINDOW_BUILT LAYER_INITIALIZED WALLPAPER_CREATED DIRECTORY_READY MONITOR_BEGIN MONITOR_FINISHED PRESENT_BEGIN PRESENT_FINISHED; do
    if runuser -u "$user" -- grep -Fxq -- "MELANIA_QA_GTK_$stage" "$base/render.log" 2>/dev/null; then
      receipt "MINT_QA_DIAG_GTK_STAGE=$stage"
    fi
  done
  for stage in LAYER_REQUEST LAYER_REJECT_NAMESPACE LAYER_REJECT_COHORT_OR_BAND LAYER_REJECT_OUTPUT LAYER_ADMITTED CONFIGURE_SENT CONFIGURE_ACK NEW_BUFFER; do
    if runuser -u "$user" -- grep -Fxq -- "MELANIA_QA_DESKTOP_$stage" "$base/render.log" 2>/dev/null; then
      receipt "MINT_QA_DIAG_DESKTOP_STAGE=$stage"
    fi
  done
}
emit_render_error() {
  local render=/run/melania-native-login/user/render.log reading category pattern
  local child_status
  child_status="$(runuser -u "$user" -- grep -m1 -E '^MELANIA_VM_NATIVE_CHILD_STATUS=[0-9]{1,3}$' "$render" 2>/dev/null || true)"
  if [[ "$child_status" =~ ^MELANIA_VM_NATIVE_CHILD_STATUS=([0-9]{1,3})$ ]]; then
    receipt "MINT_QA_DIAG_CHILD_EXIT_STATUS=${BASH_REMATCH[1]}"
  fi
  local entry=/run/melania-native-login/user/native.log
  local exe=/usr/lib/melania-native-diagnostic/melania-native
  if runuser -u "$user" -- test -s "$render"; then
    receipt MINT_QA_DIAG_RENDER_LOG_PRESENT=true
    for category in loader libseat drm panic surface; do
      case "$category" in
        loader) pattern='(error while loading shared libraries|GLIBC_[0-9.]+.*not found|symbol lookup error)' ;;
        libseat) pattern='(libseat|seatd|logind).*(failed|Failed|error|denied)' ;;
        drm) pattern='(DRM|KMS|GBM|EGL).*(failed|Failed|error|denied)' ;;
        panic) pattern='panicked at|stack overflow' ;;
        surface) pattern='(melania-desktop-surface|desktop bootstrap|desktop surface|layer shell|layer-shell).*(failed|Failed|error|denied|timed out|not found)' ;;
      esac
      if runuser -u "$user" -- grep -Eq -- "$pattern" "$render" 2>/dev/null; then
        receipt "MINT_QA_DIAG_RENDER_MATCH=$category"
      fi
    done
  else
    receipt MINT_QA_DIAG_RENDER_LOG_PRESENT=false
  fi
  for category in segfault abort killed; do
    case "$category" in
      segfault) pattern='Segmentation fault|Bus error|Illegal instruction' ;;
      abort) pattern='Aborted' ;;
      killed) pattern='Killed|Terminated' ;;
    esac
    if runuser -u "$user" -- awk -v p="$pattern" '$0 ~ p && /--packaged-session/ { found=1 } END { exit !found }' "$entry" 2>/dev/null; then
      receipt "MINT_QA_DIAG_SESSION_JOB_SIGNAL=$category"
    fi
  done
  if journalctl -b -k --no-pager -o cat | grep -Ei 'melania-native' | grep -Ei 'segfault|general protection|out of memory|oom-kill|trap' >/dev/null; then
    receipt MINT_QA_DIAG_KERNEL_REPORTED_PROCESS_FAULT=true
  fi
  if [[ -f "$exe" && ! -L "$exe" && "$(stat -c '%u:%a' "$exe")" == 0:755 ]]; then
    local linked
    linked="$(runuser -u "$user" -- env -i PATH=/usr/bin:/bin ldd "$exe" 2>&1 || true)"
    if grep -Eq 'not found' <<< "$linked"; then
      receipt MINT_QA_DIAG_LOADER_DEPENDENCY_MISSING=true
    elif grep -q 'ld-linux' <<< "$linked"; then
      receipt MINT_QA_DIAG_LOADER_DEPENDENCIES_RESOLVED=true
    fi
  fi
  # Witness emits an English reason on these exact diagnostic prefixes.
  # Permit only one short line and redact home/runtime paths and cookie-like blobs.
  reading="$(runuser -u "$user" -- grep -m1 -E '^(Melania packaged XWayland preview:|Melania packaged session validation:|NATIVE_STAGE1_BLOCKED:|[[:graph:]]+.*error while loading shared libraries:)' "$render" 2>/dev/null || true)"
  if [[ -z "$reading" ]]; then
    receipt MINT_QA_DIAG_RENDER_EXIT_REASON_UNAVAILABLE=true
    return 0
  fi
  reading="$(printf '%s\n' "$reading" | LC_ALL=C tr -cd '[:print:]\n' | sed -E 's#(/home|/run/user|/tmp)/[^[:space:]]+#<private-path>#g;s/[[:xdigit:]]{24,}/<redacted>/g' | cut -c1-220)"
  receipt "MINT_QA_DIAG_RENDER_EXIT_REASON=$reading"
}

# The panel, renderer and desktop share an output stream. Snapshot only
# fixed diagnostic tokens before slower service checks can outlive the child.
display_receipts_seen=''
capture_display_receipt() {
  local render="$1" token
  local pattern='MELANIA_QA_GTK_(?:DISPLAY_CHILD_MISSING|DISPLAY_CHILD_UNRECOGNIZED|DISPLAY_RUNTIME_UNVERIFIED|DISPLAY_SOCKET_UNVERIFIED|DISPLAY_MANAGER_UNAVAILABLE|DISPLAY_MANAGER_MISSING|DISPLAY_MANAGER_MATCHES|DISPLAY_MANAGER_DIFFERS|PORTAL_HANDOFF_WRITTEN|PORTAL_HANDOFF_WRITE_FAILED)(?![A-Z_])'
  while IFS= read -r token; do
    case " $display_receipts_seen " in *" $token "*) continue ;; esac
    display_receipts_seen="$display_receipts_seen $token"
    receipt "MINT_QA_DIAG_GTK_STAGE=${token#MELANIA_QA_GTK_}"
  done < <(runuser -u "$user" -- env LC_ALL=C grep -aPo -- "$pattern" "$render" 2>/dev/null || true)
}
# Discardable VM only. Retry the one failed user unit at most once, after
# the manual native-login witness and the trace's exact owned handoff exist.
portal_retry_attempted=0
portal_retry_last=
portal_bus_last=
portal_retry_initial_id=
portal_retry_gate_last=
portal_retry_gate() {
  local reason="$1"
  case "$reason" in
    bus_unavailable|native_witness_missing|runtime_unverified|handoff_missing|handoff_type_invalid|handoff_metadata_unverified|handoff_owner_mismatch|handoff_mode_mismatch|handoff_size_mismatch|handoff_unreadable|handoff_invalid|wayland_socket_unverified|probe_unavailable|unit_active|unit_activating|unit_inactive|unit_deactivating|unit_unknown|eligible) ;;
    *) reason=probe_unavailable ;;
  esac
  if [[ "$reason" != "$portal_retry_gate_last" ]]; then
    portal_retry_gate_last="$reason"
    receipt "MINT_QA_PORTAL_RETRY_GATE=$reason"
  fi
}
# Passive one-shot snapshot of ownership; listing does not activate a unit.
portal_retry_bus_snapshot() {
  local rt="$1" snapshot state
  snapshot="$(timeout --kill-after=1s 1s runuser -u "$user" -- env LC_ALL=C busctl \
    --address="unix:path=$rt/bus" --no-pager --no-legend --acquired list 2>/dev/null)" || return 0
  state="$(LC_ALL=C awk '
    $1 == "org.melaniadesktop.Desktop" { desktop=1 }
    $1 == "org.freedesktop.portal.Desktop" { portal=1 }
    $1 == "org.freedesktop.impl.portal.desktop.gtk" { gtk=1 }
    END { printf "desktop:%d,portal:%d,gtk:%d", desktop, portal, gtk }
  ' <<< "$snapshot")"
  if [[ "$state" != "$portal_bus_last" ]]; then
    portal_bus_last="$state"
    receipt "MINT_QA_PORTAL_RETRY_BUS=$state"
  fi
}
portal_retry_outcome() {
  [[ "$portal_retry_attempted" = 1 && "$user" = mintqa && "$portal_dropin_created" = 1 ]] || return 0
  local uid="$portal_uid" rt="/run/user/$portal_uid" props state=unknown result=unknown id= relation=unknown token
  local -a scope
  if [[ "$uid" =~ ^[1-9][0-9]{0,8}$ && -S "$rt/bus" && ! -L "$rt/bus" ]]; then
    scope=(runuser -u "$user" -- env LC_ALL=C XDG_RUNTIME_DIR="$rt" DBUS_SESSION_BUS_ADDRESS="unix:path=$rt/bus")
    portal_retry_bus_snapshot "$rt"
    props="$(timeout --kill-after=1s 2s "${scope[@]}" systemctl --user show --property=ActiveState --property=Result --property=InvocationID -- xdg-desktop-portal-gtk.service 2>/dev/null || true)"
    while IFS= read -r token; do
      case "$token" in
        ActiveState=active|ActiveState=activating|ActiveState=failed|ActiveState=inactive|ActiveState=deactivating) state="${token#*=}" ;;
        Result=success|Result=exit-code|Result=start-limit-hit|Result=timeout|Result=signal|Result=resources|Result=protocol) result="${token#*=}" ;;
        InvocationID=*) id="${token#*=}" ;;
      esac
    done <<< "$props"
    if [[ "$id" =~ ^[a-f0-9]{32}$ && "$id" != 00000000000000000000000000000000 && "$portal_retry_initial_id" =~ ^[a-f0-9]{32}$ && "$portal_retry_initial_id" != 00000000000000000000000000000000 ]]; then
      if [[ "$id" = "$portal_retry_initial_id" ]]; then relation=same; else relation=new; fi
    fi
  fi
  token="$state:$result:$relation"
  if [[ "$token" != "$portal_retry_last" ]]; then
    portal_retry_last="$token"
    receipt "MINT_QA_PORTAL_RETRY_OUTCOME=$token"
  fi
}
retry_qa_gtk_portal() {
  [[ "$portal_retry_attempted" = 0 && "$user" = mintqa && "$portal_dropin_created" = 1 ]] || return 0
  local uid="$portal_uid" rt="/run/user/$portal_uid" guard inspect_only="${1:-false}"
  local -a scope
  if [[ ! "$uid" =~ ^[1-9][0-9]{0,8}$ || ! -S "$rt/bus" || -L "$rt/bus" ]]; then
    portal_retry_gate bus_unavailable
    return 0
  fi
  if ! runuser -u "$user" -- grep -Eq '^MELANIA_QEMU_LIGHTDM_MANUAL_SESSION=native uid=[0-9]+ id=[A-Za-z0-9]+ vt=[1-9][0-9]*$' /run/melania-native-login/user/native.log 2>/dev/null; then
    portal_retry_gate native_witness_missing
    return 0
  fi
  # Same strict one-shot gates. A user-owned probe reports only bounded exit
  # codes; do not copy the path, contents, socket, UID, or D-Bus identifiers.
  guard=0
  timeout --kill-after=1s 2s runuser -u "$user" -- bash -c '
    set -e
    rt=$1; uid=$2; f="$rt/melania-mint-qa-portal-display.env"
    [[ -d "$rt" && ! -L "$rt" && "$(stat -c "%u" -- "$rt")" = "$uid" ]] || exit 81
    [[ ! -L "$f" ]] || exit 86
    [[ -e "$f" ]] || exit 82
    [[ -f "$f" ]] || exit 86
    meta=$(stat -c "%u:%a:%s" -- "$f") || exit 87
    [[ "${meta%%:*}" = "$uid" ]] || exit 88
    rest=${meta#*:}
    [[ "${rest%%:*}" = 600 ]] || exit 89
    [[ "${rest#*:}" = 38 ]] || exit 90
    IFS= read -r line < "$f" || exit 83
    [[ "$line" =~ ^WAYLAND_DISPLAY=melania-native-seat-[1-8]$ ]] || exit 84
    socket="$rt/${line#WAYLAND_DISPLAY=}"
    [[ -S "$socket" && ! -L "$socket" && "$(stat -c "%u" -- "$socket")" = "$uid" ]] || exit 85
  ' bash "$rt" "$uid" >/dev/null 2>&1 || guard=$?
  case "$guard" in
    0) ;;
    81) portal_retry_gate runtime_unverified; return 0 ;;
    82) portal_retry_gate handoff_missing; return 0 ;;
    86) portal_retry_gate handoff_type_invalid; return 0 ;;
    87) portal_retry_gate handoff_metadata_unverified; return 0 ;;
    88) portal_retry_gate handoff_owner_mismatch; return 0 ;;
    89) portal_retry_gate handoff_mode_mismatch; return 0 ;;
    90) portal_retry_gate handoff_size_mismatch; return 0 ;;
    83) portal_retry_gate handoff_unreadable; return 0 ;;
    84) portal_retry_gate handoff_invalid; return 0 ;;
    85) portal_retry_gate wayland_socket_unverified; return 0 ;;
    *) portal_retry_gate probe_unavailable; return 0 ;;
  esac
  scope=(runuser -u "$user" -- env LC_ALL=C XDG_RUNTIME_DIR="$rt" DBUS_SESSION_BUS_ADDRESS="unix:path=$rt/bus")
  local unit=xdg-desktop-portal-gtk.service status
  status="$(timeout --kill-after=1s 2s "${scope[@]}" systemctl --user show --property=ActiveState --value -- "$unit" 2>/dev/null || true)"
  case "$status" in
    failed) portal_retry_gate eligible ;;
    active|activating|inactive|deactivating) portal_retry_gate "unit_$status"; return 0 ;;
    *) portal_retry_gate unit_unknown; return 0 ;;
  esac
  [[ "$inspect_only" = false ]] || return 0
  portal_retry_initial_id="$(timeout --kill-after=1s 2s "${scope[@]}" systemctl --user show --property=InvocationID --value -- "$unit" 2>/dev/null || true)"
  portal_retry_attempted=1
  if timeout --kill-after=1s 2s "${scope[@]}" systemctl --user start --no-block -- "$unit" >/dev/null 2>&1; then
    receipt MINT_QA_PORTAL_RETRY=submitted_after_handoff
    portal_retry_bus_snapshot "$rt"
  else
    receipt MINT_QA_PORTAL_RETRY=submission_failed
  fi
}
observe() {
  local mode="$1" marker="$2" action="$3" complete="$4" i
  for ((i=0;i<190;i++)); do
    if seen "$mode" "$marker" && bash "$witness" "$action"; then
      if [[ "$mode" = native ]]; then capture_display_receipt /run/melania-native-login/user/render.log; portal_diag; fi
      receipt "$complete"
      return 0
    fi
    if [[ "$mode" = native ]]; then
      capture_display_receipt /run/melania-native-login/user/render.log
      retry_qa_gtk_portal
      if (( i % 3 == 0 )); then
        if [[ "$user" = mintqa && "$portal_dropin_created" = 1 &&
             "$portal_uid" =~ ^[1-9][0-9]{0,8}$ &&
             -S "/run/user/$portal_uid/bus" && ! -L "/run/user/$portal_uid/bus" ]]; then
          portal_retry_bus_snapshot "/run/user/$portal_uid"
        fi
        portal_retry_outcome
      fi
      desktop_activation_diag /run/melania-native-login/user/render.log
    fi
    if (( i % 7 == 0 )); then
      diag "$mode"
      if [[ "$mode" = native ]]; then
        local failure_case
        for failure_case in installed_packaged_compositor_exited packaged_panel_first_scanout_timeout packaged_desktop_first_scanout_timeout packaged_shell_not_owned_by_installed_compositor packaged_x11_ready_timeout packaged_x11_compositor_exited; do
          if seen "$mode" "MELANIA_QEMU_DM_SESSION_FAIL=$failure_case"; then
            receipt "MINT_QA_DIAG_KNOWN_NATIVE_FAILURE=$failure_case"
            capture_display_receipt /run/melania-native-login/user/render.log
            retry_qa_gtk_portal true
            emit_render_error
            portal_retry_outcome
            if [[ "$portal_retry_attempted" = 0 ]]; then receipt MINT_QA_PORTAL_RETRY=not_eligible; fi
            return 1
          fi
        done
      fi
    fi
    sleep 2
  done
  diag "$mode"
  return 1
}
phase=native_login_and_retirement
observe native MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true retire-native MINT_LIGHTDM_NATIVE_SESSION_RETIRED=true
phase=restore_unmodified_desktop_before_fallback
restore_qa_portal
restore_stock_desktop
phase=labwc_login_and_retirement
lightdm_baseline
observe labwc MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true finish MINT_LIGHTDM_TWO_MANUAL_SESSIONS_RETIRED=true
phase=cleanup
bash "$witness" cleanup
receipt MINT_LIGHTDM_TEST_ENTRIES_REMOVED=true
