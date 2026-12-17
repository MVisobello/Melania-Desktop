#!/usr/bin/env bash
# A second manually selected LightDM login, never a renderer swap.
[[ "$mode" == labwc && "${login[Service]:-}" == lightdm ]] || fail expected_lightdm_fallback
trusted "$base/native-session-retired" 444 || fail missing_root_native_retirement
previous="$(cat "$base/native-session-retired")"
[[ "$previous" =~ ^[A-Za-z0-9]+$ && "$previous" != "$XDG_SESSION_ID" ]] || fail stale_fallback_session
if loginctl show-session "$previous" -p Id --value >/dev/null 2>&1; then
  fail old_lightdm_session_still_exists
fi
grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$work/native.log" ||
  fail no_native_release_evidence
[[ ! -e "$work/labwc-client.ok" && ! -L "$work/labwc-client.ok" &&
   ! -L "$work/empty-config" && "$(stat -c '%u:%a:%F' "$work/empty-config")" == "$EUID:700:directory" ]] ||
  fail invalid_fallback_work_directory
trusted "$payload/login-labwc-client.sh" 755 || fail untrusted_labwc_client
child=''
cleanup() { if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; fi; }
trap cleanup EXIT
# Pixman is specific to the Noble VirtIO fallback fixture; DRM and real login are required.
WLR_BACKENDS=drm,libinput WLR_RENDERER=pixman /usr/bin/labwc -C "$work/empty-config" \
  -s "/usr/bin/bash $payload/login-labwc-client.sh" >"$work/labwc-server.log" 2>&1 &
child=$!
for ((i=0;i<300;i++)); do
  [[ -f "$work/labwc-client.ok" ]] && break
  kill -0 "$child" || break
  sleep .1
done
[[ -f "$work/labwc-client.ok" && "$(readlink "/proc/$child/exe")" == /usr/bin/labwc ]] ||
  fail no_real_labwc_client
kill -TERM "$child"
wait "$child" || fail labwc_shutdown_failed
child=''
printf '%s\n' 'MELANIA_QEMU_LIGHTDM_FRESH_LABWC_CLIENT_AND_LOGOUT=true'
