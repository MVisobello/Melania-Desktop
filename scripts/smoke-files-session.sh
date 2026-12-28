#!/usr/bin/env bash
# Real GTK app interaction on an isolated Xvfb display; normal process closes.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
BIN="$ROOT/target/debug/melania-files"
[[ -x "$BIN" && -n "${DISPLAY:-}" ]] || exit 3
temp="$(mktemp -d)"
out="$ROOT/reports/files-session"
mkdir -p "$out" "$temp/home/Prima" "$temp/home/Seconda" "$temp/home/Terza" "$temp/config" "$temp/runtime"
chmod 700 "$temp/runtime"
export HOME="$temp/home" XDG_CONFIG_HOME="$temp/config" XDG_STATE_HOME="$temp/state" XDG_RUNTIME_DIR="$temp/runtime"
export XDG_DATA_HOME="$temp/data" XDG_CACHE_HOME="$temp/cache"
export MELANIA_SMOKE_FILES_SESSION=1 MELANIA_SMOKE_FILES_TYPE_FILTER=1 MELANIA_SMOKE_FILES_TABS=1 MELANIA_SMOKE_FILES_LISTING=1 GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo
# Keep the fixture independent of installed favorites, theme and user files.
printf 'prima\n' >"$HOME/Prima/Prima.txt"
printf 'seconda\n' >"$HOME/Seconda/Seconda.txt"
state="$XDG_STATE_HOME/melania/files-session/session.v1"
pid='' wid='' log=''
cleanup(){
  if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true;fi
  cp "$state" "$out/session-state.txt" 2>/dev/null || true
  rm -rf "$temp"
}
trap cleanup EXIT
fail(){ echo "FAIL: $*" >&2; [[ -n "$log" ]] && cat "$log" >&2 || true; scrot -z -o "$out/failure.png" || true; exit 1; }
start(){
  local stage="$1";shift
  log="$out/$stage.log"
  "$BIN" "$@" >"$log" 2>&1 &
  pid=$!
  for _ in $(seq 1 100);do
    kill -0 "$pid" 2>/dev/null || fail "Files closed unexpectedly at $stage"
    wid="$(xdotool search --onlyvisible --pid "$pid" --name 'Melania Files' 2>/dev/null | head -n1||true)"
    if [[ -n "$wid" ]]&&grep -q '^MELANIA_FILES_LISTING_READY' "$log";then break;fi
    sleep .12
  done
  [[ -n "$wid" ]]||fail "No Files toplevel"
  grep -q '^MELANIA_FILES_LISTING_READY' "$log"||fail "No actual listing"
  xdotool windowfocus --sync "$wid"
  sleep .3
}
wait_title(){
  local name="$1"
  for _ in $(seq 1 50);do
    [[ "$(xdotool getwindowname "$wid" 2>/dev/null||true)" == "$name — Melania Files" ]]&&return
    sleep .1
  done
  fail "Expected live window title $name"
}
control(){
  local name="$1" before="${2:-0}" coords x y
  for _ in $(seq 1 80);do
    coords="$(awk -v n="$name" '$1=="MELANIA_FILES_SESSION_CONTROL"&&$2==n{print $3,$4}' "$log"|tail -n1)"
    [[ -n "$coords" && "$(grep -c "^MELANIA_FILES_SESSION_CONTROL $name " "$log"||true)" -gt "$before" ]]&&break
    sleep .1
  done
  [[ "$coords" =~ ^[0-9]+\ [0-9]+$ ]]||fail "Control $name missing"
  read -r x y <<<"$coords"
  xdotool mousemove --window "$wid" "$x" "$y" click 1
  sleep .25
}
close_normally(){
  control close
  for _ in $(seq 1 100);do ! kill -0 "$pid" 2>/dev/null&&break;sleep .1;done
  ! kill -0 "$pid" 2>/dev/null||fail "Normal close did not exit"
  wait "$pid";pid=''
}
go(){
  local path="$1"
  xdotool key --clearmodifiers ctrl+l
  xdotool key --clearmodifiers ctrl+a
  xdotool type --clearmodifiers "$path"
  xdotool key --clearmodifiers Return
  wait_title "$(basename "$path")"
  sleep .35
}
assert_state(){
  python3 - "$state" "$HOME" "$1" <<'PY'
import os,stat,sys
from pathlib import Path
state=Path(sys.argv[1]); home=Path(sys.argv[2]); mode=sys.argv[3]
assert stat.S_IMODE(state.stat().st_mode)==0o600
lines=state.read_text().splitlines(); assert lines[:2]==['MELANIA_FILES_TABS_V1','1']
paths=[Path(bytes.fromhex(line.split('\t',1)[0]).decode()) for line in lines[3:]]
if mode=='two':
    assert paths==[home/'Prima',home/'Seconda'],paths
    assert lines[2]=='1',lines
else: assert not paths and lines[2]=='0',lines
PY
}
start default
go "$HOME/Prima";close_normally
[[ ! -e "$state" ]]||fail "Default-off session wrote paths"
start optin
control more
control enable
xdotool key Escape
go "$HOME/Prima"
xdotool key --clearmodifiers ctrl+t
sleep .3
go "$HOME/Seconda"
xdotool key --clearmodifiers ctrl+t
sleep .3
go "$HOME/Terza"
rmdir "$HOME/Terza" # stale directory must not be persisted
sleep .2
close_normally
assert_state two
start restored
grep -Fqx 'MELANIA_FILES_SESSION_RESTORED count=2 active=1' "$log"||fail "Not restored exactly two actual tabs"
wait_title Seconda
scrot -z -o "$out/restored-tabs.png"
xdotool key --clearmodifiers ctrl+Page_Up
wait_title Prima
# Existing closed-tab restore remains a separate in-process operation.
xdotool key --clearmodifiers ctrl+w
wait_title Seconda
xdotool key --clearmodifiers ctrl+shift+t
wait_title Prima
control more
control clear
xdotool key Escape
close_normally
assert_state empty
start forgotten
wait_title home
! grep -q '^MELANIA_FILES_SESSION_RESTORED' "$log"||fail "Reset incorrectly restored stale tabs"
scrot -z -o "$out/forgotten-tabs.png"
close_normally
echo 'MELANIA_FILES_SESSION_REAL=PASS'|tee "$out/result.log"

# Real direct type-to-filter: first character must not be lost, while Ctrl+F
# remains available. The location entry still receives its own text.
mkdir -p "$HOME/Filtri"
printf 'a\n' >"$HOME/Filtri/Alfa.txt"
printf 'b\n' >"$HOME/Filtri/lfa.txt"
printf 'g\n' >"$HOME/Filtri/Gamma.txt"
wait_filter(){
  local count="$1" chars="$2" before="$3" pattern
  pattern="^MELANIA_FILES_TYPE_FILTER_RENDERED count=$count query_chars=$chars$"
  for _ in $(seq 1 80);do [[ "$(grep -c "$pattern" "$log"||true)" -gt "$before" ]]&&return;sleep .1;done
  fail "Expected current local filter count=$count query_chars=$chars"
}
start typefilter "$HOME/Filtri"
wait_title Filtri
grep -Fqx 'MELANIA_FILES_TYPE_FILTER_RENDERED count=3 query_chars=0' "$log"||fail "Missing full local listing"
# The initial page is focused on its listing: no click or Ctrl+F to start.
before="$(grep -c '^MELANIA_FILES_TYPE_FILTER_RENDERED count=1 query_chars=4$' "$log"||true)"
xdotool type --clearmodifiers 'Alfa'
wait_filter 1 4 "$before"
grep -Fqx 'MELANIA_FILES_TYPE_FILTER_STARTED' "$log"||fail "No genuine direct key route"
scrot -z -o "$out/direct-type-filter.png"
before="$(grep -c '^MELANIA_FILES_TYPE_FILTER_RENDERED count=3 query_chars=0$' "$log"||true)"
xdotool key Escape
wait_filter 3 0 "$before"
before="$(grep -c '^MELANIA_FILES_TYPE_FILTER_RENDERED count=1 query_chars=5$' "$log"||true)"
xdotool key --clearmodifiers ctrl+f
xdotool type --clearmodifiers 'Gamma'
wait_filter 1 5 "$before"
# A shortcut into path editing must not be swallowed by the filter.
go "$HOME/Prima"
wait_title Prima
close_normally
echo 'MELANIA_FILES_TYPE_FILTER_REAL=PASS'|tee -a "$out/result.log"
