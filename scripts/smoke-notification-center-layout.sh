#!/usr/bin/env bash
# Real, disposable nested labwc / GTK / D-Bus regression. It never uses the
# host desktop's notification service. Screenshots are actual Xvfb pixels.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ "${1:-}" != --inside ]]; then
    for tool in Xvfb xvfb-run xdotool scrot labwc wlrctl dbus-run-session notify-send busctl python3; do
        command -v "$tool" >/dev/null || { echo "BLOCKED: missing $tool" >&2; exit 3; }
    done
    BIN="${MELANIA_BIN_DIR:-$ROOT/target/release}"
    [[ -x "$BIN/melania-notifyctl" && -x "$BIN/melania-panel" ]] || {
        echo 'BLOCKED: compile the session binaries and melania-notifyctl first' >&2; exit 3; }
    export MELANIA_BIN_DIR="$(cd "$BIN" && pwd)"
    bash "$ROOT/scripts/melania-labwc-session" --stage >/dev/null
    # Different real output geometries and every normal appearance.
    if [[ $# -eq 3 ]]; then
        cases=("$1:$2:$3")
    elif [[ $# -eq 0 ]]; then
        cases=(aero:1024:600 light:1024:600 dark:800:480)
    else
        echo "Usage: $0 [aero|light|dark width height]" >&2; exit 2
    fi
    for case in "${cases[@]}"; do
        IFS=: read -r theme width height <<< "$case"
        [[ "$theme" =~ ^(aero|light|dark)$ && "$width" =~ ^[0-9]+$ && "$height" =~ ^[0-9]+$ ]] || exit 2
        xvfb-run -a -s "-screen 0 ${width}x${height}x24 -nolisten tcp" \
            dbus-run-session -- env MELANIA_NOTIFICATION_SMOKE_PRIVATE_BUS=1 "$0" --inside "$theme" "$width" "$height"
    done
    exit
fi
shift
theme="$1";width="$2";height="$3"
[[ "$theme" =~ ^(aero|light|dark)$ && "$width" =~ ^[0-9]+$ && "$height" =~ ^[0-9]+$ ]] || exit 2
[[ "${MELANIA_NOTIFICATION_SMOKE_PRIVATE_BUS:-}" == 1 && -n "${DISPLAY:-}" && -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]] || exit 3
unset WAYLAND_DISPLAY
# --inside is only entered from the private bus and display above. Refuse a
# host bus with the normal service already acquired; never replace it.
if busctl --user status org.freedesktop.Notifications >/dev/null 2>&1; then
    echo 'BLOCKED: notification service already present on test bus' >&2; exit 3
fi
OUT="$ROOT/reports/notification-center-$theme-${width}x${height}"
mkdir -p "$OUT"
tmp="$(mktemp -d -t melania-notification-layout-XXXXXX)"
child=''
cleanup(){
    [[ -z "$child" ]] || { kill "$child" 2>/dev/null || true; wait "$child" 2>/dev/null || true; }
    cp "$tmp/session.log" "$OUT/session.log" 2>/dev/null || true
    rm -rf -- "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_RUNTIME_DIR="$tmp/runtime"
export XDG_DATA_HOME="$tmp/data" XDG_STATE_HOME="$tmp/state"
mkdir -m 700 -p "$HOME/Desktop" "$XDG_CONFIG_HOME/melania" "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
case "$theme" in
    aero) dark=false; glass=true;;
    light) dark=false; glass=false;;
    dark) dark=true; glass=false;;
esac
printf 'dark_mode=%s\naero_glass=%s\ndo_not_disturb=false\nanimations=false\n' "$dark" "$glass" >"$XDG_CONFIG_HOME/melania/settings.conf"
chmod 600 "$XDG_CONFIG_HOME/melania/settings.conf"
export PATH="$MELANIA_BIN_DIR:$PATH" WLR_BACKENDS=x11 GDK_BACKEND=wayland
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe GSK_RENDERER=cairo
export MELANIA_SMOKE_NOTIFICATION_SWITCH=1 MELANIA_SMOKE_NOTIFICATION_LAYOUT=1
# The script itself already runs within a newly created private D-Bus bus;
# nested-in-bus allows the test producer and notifyctl to share it safely.
bash "$ROOT/scripts/melania-labwc-session" --nested-in-bus >"$tmp/session.log" 2>&1 & child=$!
for _ in $(seq 1 150);do
    kill -0 "$child" || { cat "$tmp/session.log" >&2; exit 1; }
    busctl --user status org.freedesktop.Notifications >/dev/null 2>&1 &&
        grep -q 'MELANIA_SMOKE_NOTIFICATION_CLICK_OK' "$tmp/session.log" && break
    sleep .15
done
busctl --user status org.freedesktop.Notifications >/dev/null
grep -q 'MELANIA_SMOKE_NOTIFICATION_CLICK_OK' "$tmp/session.log"
# Fit the nested X11 backend to the requested geometry without resizing the
# host display; the only visible window is the test compositor.
window="$(xdotool search --onlyvisible --name 'wlroots - X11' | head -n1)"
[[ -n "$window" ]] || { echo 'FAIL: nested compositor window missing' >&2; exit 1; }
xdotool windowsize --sync "$window" "$width" "$height"
wait_layout(){
    # Wait for the latest rendered GTK geometry, not an earlier log or a
    # fixture PNG. Header/footer must be wholly within the allocated panel.
    local count="$1" actions="$2" read_state="$3" clear_state="$4" dnd="$5" scrolling="$6"
    for _ in $(seq 1 80);do
        kill -0 "$child" || break
        if python3 - "$tmp/session.log" "$count" "$actions" "$read_state" "$clear_state" "$dnd" "$scrolling" "$width" "$height" <<'PY' >/dev/null 2>&1
import re,sys,pathlib
p,count,actions,read,clear,dnd,scrolling,w,h=sys.argv[1:]
rows=re.findall(r'^MELANIA_NOTIFICATION_LAYOUT notices=(\d+) window=(\d+)x(\d+) bounded=(\w+) actions=(\w+) read=(\w+) clear=(\w+) dnd=(\w+) scroll=(\d+)$',pathlib.Path(p).read_text(errors='replace'),re.M)
assert rows, 'no mapped center'
c,aw,ah,b,a,r,k,d,s=rows[-1]
assert c==count and b=='true' and (a,r,k,d)==(actions,read,clear,dnd),rows[-1]
assert 0<int(aw)<=int(w)-24 and 0<int(ah)<=int(h)-126,rows[-1]
assert (int(s)>0)==(scrolling=='true'),rows[-1]
if count=='0': assert int(ah)<=258,rows[-1]
PY
        then return; fi
        sleep .2
    done
    tail -40 "$tmp/session.log" >&2
    echo "FAIL: real notification layout did not reach requested state $count/$actions/$read_state/$clear_state/$dnd/$scrolling" >&2
    exit 1
}
wait_layout 0 false false false false false
scrot -z -o "$OUT/empty.png"
# Real notification delivery; literal markup must remain text and long
# summaries/bodies must not force horizontal overflow on the small screen.
for index in $(seq 1 16);do
    notify-send -t 0 -a MelaniaSmoke "Notifica $index <b>test</b>" \
        "Messaggio di prova, con testo sufficientemente lungo per verificare l'impaginazione e lo scorrimento. Avviso $index."
done
wait_layout 16 true true true false true
scrot -z -o "$OUT/history.png"
# The UI uses these exact commands. Verify the actual private service's
# read/clear transitions are reflected in the real widget state as well.
melania-notifyctl mark-read
wait_layout 16 true false true false true
scrot -z -o "$OUT/read.png"
mapfile -t ids < <(python3 - "$XDG_RUNTIME_DIR/melania/notifications.json" <<'PY'
import json,sys
print(*[n['id'] for n in json.load(open(sys.argv[1]))['notifications']],sep='\n')
PY
)
[[ "${#ids[@]}" == 16 ]]
melania-notifyctl close-all "${ids[@]}"
wait_layout 0 false false false false false
# A settings write from another Melania component must reflect on the switch.
python3 - "$XDG_CONFIG_HOME/melania/settings.conf" <<'PY'
import pathlib,sys,os
p=pathlib.Path(sys.argv[1]);tmp=p.with_suffix('.tmp')
tmp.write_text(p.read_text().replace('do_not_disturb=false','do_not_disturb=true'))
os.chmod(tmp,0o600);os.replace(tmp,p)
PY
wait_layout 0 false false false true false
scrot -z -o "$OUT/dnd.png"
echo "MELANIA_NOTIFICATION_CENTER_REAL=PASS theme=$theme output=${width}x${height}"
