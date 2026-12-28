#!/usr/bin/env bash
# Real isolated notification daemon + Settings switches under the nested
# Wayland session. No host configuration, notifications or external apps.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
BIN="$ROOT/target/debug"
OUT="$ROOT/reports/notification-app-controls"
mkdir -p "$OUT"
temp="$(mktemp -d)"
daemon='' compositor='' settings=''
cleanup(){
    for pid in "$settings" "$compositor" "$daemon"; do
        if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null || true;wait "$pid" 2>/dev/null || true;fi
    done
    cat "$OUT/daemon.log" "$OUT/settings.log" "$OUT/compositor.log" 2>/dev/null || true
    rm -rf "$temp"
}
trap cleanup EXIT
export HOME="$temp/home" XDG_RUNTIME_DIR="$temp/runtime" XDG_CONFIG_HOME="$temp/config"
export XDG_DATA_HOME="$temp/data" XDG_STATE_HOME="$temp/state"
mkdir -m 700 -p "$HOME/Desktop" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
export PATH="$BIN:$PATH" GDK_BACKEND=wayland MELANIA_ROOT="$ROOT" MELANIA_SMOKE_NOTIFICATION_APPS=1
printf 'icon_theme=Melania-Fluent-Light\naero_glass=true\n' >"$XDG_CONFIG_HOME/melania/settings.conf"
# Two actual distinct processes, deliberately using the same display name.
# The same libnotify binary is copied to two separate verified executable paths;
# the kernel identity, not the provided label, decides which app is suppressed.
install -m 700 "$(command -v notify-send)" "$temp/DemoMail"
install -m 700 "$(command -v notify-send)" "$temp/DemoCalendar"
snapshot="$XDG_RUNTIME_DIR/melania/notifications.json"
rules="$XDG_CONFIG_HOME/melania/notification-rules/blocked.json"
start_daemon(){
    "$BIN/melania-notifyd" >>"$OUT/daemon.log" 2>&1 & daemon=$!
    for _ in $(seq 1 60);do
        busctl --user status org.freedesktop.Notifications >/dev/null 2>&1 && break
        kill -0 "$daemon"
        sleep .1
    done
    busctl --user status org.freedesktop.Notifications >/dev/null
}
start_daemon
"$temp/DemoMail" -a SameName "Mail initial" "Real notice"
"$temp/DemoCalendar" -a SameName "Calendar initial" "Real notice"
python3 - "$snapshot" "$temp" <<'PY'
import json,sys,pathlib
data=json.load(open(sys.argv[1]));root=pathlib.Path(sys.argv[2])
assert len(data["notifications"])==2,data
assert set(data["applications"])=={str(root/"DemoMail"),str(root/"DemoCalendar")},data
assert {n["verified_executable"] for n in data["notifications"]}==set(data["applications"]),data
PY
"$BIN/melania-compositor" --command "$BIN/melania-desktop-surface" --command "$BIN/melania-panel" >"$OUT/compositor.log" 2>&1 & compositor=$!
for _ in $(seq 1 120);do
    kill -0 "$compositor"
    WAYLAND_DISPLAY="$(sed -n 's/^Melania nested Wayland ready: WAYLAND_DISPLAY=//p' "$OUT/compositor.log" |head -n1)"
    [[ -n "$WAYLAND_DISPLAY" && -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep .15
done
export WAYLAND_DISPLAY
test -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
MELANIA_CONTROL_SOCKET="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*control.sock' -print -quit)"
export MELANIA_CONTROL_SOCKET
test -S "$MELANIA_CONTROL_SOCKET"
"$BIN/melania-settings" notifications >"$OUT/settings.log" 2>&1 & settings=$!
settings_id=''
for _ in $(seq 1 120);do
    settings_id="$("$BIN/melania-winctl" list |awk -F '\t' 'index($4,"Melania — Impostazioni"){print $1;exit}')"
    [[ "$settings_id" =~ ^[0-9]+$ ]] && grep -q '^MELANIA_NOTIFICATION_SWITCH_RECT ' "$OUT/settings.log" && break
    sleep .15
done
[[ "$settings_id" =~ ^[0-9]+$ ]]
"$BIN/melania-winctl" activate "$settings_id"
HOST_WINDOW="$(xdotool search --onlyvisible --pid "$compositor" 2>/dev/null |head -n1 || true)"
if [[ -z "$HOST_WINDOW" ]];then
    HOST_WINDOW="$(xdotool search --onlyvisible --name . 2>/dev/null |head -n1 || true)"
fi
test -n "$HOST_WINDOW"
xdotool windowfocus --sync "$HOST_WINDOW"
sleep .8
click_mail(){
    read -r ix iy < <(awk '$1=="MELANIA_NOTIFICATION_SWITCH_RECT"{x=$2;y=$3}END{print x,y}' "$OUT/settings.log")
    [[ "$ix" =~ ^[0-9]+$ && "$iy" =~ ^[0-9]+$ ]]
    # Only normal toplevel is Settings, in the compositor's default 59,57 frame.
    xdotool mousemove "$((ix+59))" "$((iy+57))" click 1
}
scrot -z -o "$OUT/melania-notifiche-app-prima.png"
click_mail
for _ in $(seq 1 40);do [[ -s "$rules" ]] && break;sleep .15;done
python3 - "$rules" "$temp" <<'PY'
import json,sys,pathlib,stat
p=pathlib.Path(sys.argv[1]);data=json.load(p.open())
assert data["blocked"]==[str(pathlib.Path(sys.argv[2])/"DemoMail")],data
assert stat.S_IMODE(p.stat().st_mode)==0o600
assert stat.S_IMODE(p.parent.stat().st_mode)==0o700
PY
# Confirm actual D-Bus delivery decisions, including an untrusted name that is
# identical on both senders, and important messages from a muted executable.
"$temp/DemoMail" -a DifferentName "Ordinary muted" "must not appear"
"$temp/DemoCalendar" -a SameName "Calendar still shown" "allowed"
"$temp/DemoMail" -u critical -a SameName "Critical still shown" "allowed"
"$temp/DemoMail" -h string:category:security.warning -a SameName "Security still shown" "allowed"
python3 - "$snapshot" <<'PY'
import json,sys
data=json.load(open(sys.argv[1]))
summaries={n["summary"] for n in data["notifications"]}
assert len(data["notifications"])==5,data
assert summaries=={"Mail initial","Calendar initial","Calendar still shown","Critical still shown","Security still shown"},data
assert all(n["unread"] for n in data["notifications"])
PY
for _ in $(seq 1 40);do grep -Fqx 'MELANIA_NOTIFICATION_BADGE_VISIBLE=5' "$OUT/compositor.log" && break;sleep .15;done
grep -Fqx 'MELANIA_NOTIFICATION_BADGE_VISIBLE=5' "$OUT/compositor.log"
scrot -z -o "$OUT/melania-notifiche-app-disattivata.png"
# Persist across real daemon restart; the rules are not a session-only flag.
kill "$daemon";wait "$daemon" || true;daemon=''
start_daemon
"$temp/DemoMail" -a SameName "Muted after restart" "must not appear"
"$temp/DemoCalendar" -a SameName "Other after restart" "allowed"
python3 - "$snapshot" <<'PY'
import json,sys
data=json.load(open(sys.argv[1]))
assert [n["summary"] for n in data["notifications"]]==["Other after restart"],data
PY
click_mail
for _ in $(seq 1 40);do
    if python3 -c 'import json,sys;assert not json.load(open(sys.argv[1]))["blocked"]' "$rules" >/dev/null 2>&1;then break;fi
    sleep .15
done
python3 -c 'import json,sys;assert not json.load(open(sys.argv[1]))["blocked"]' "$rules"
"$temp/DemoMail" -a SameName "Mail reenabled" "allowed"
python3 - "$snapshot" <<'PY'
import json,sys
data=json.load(open(sys.argv[1]))
assert {n["summary"] for n in data["notifications"]}=={"Other after restart","Mail reenabled"},data
PY
scrot -z -o "$OUT/melania-notifiche-app-riattivata.png"
echo 'MELANIA_NOTIFICATION_APP_CONTROLS_REAL=PASS'
