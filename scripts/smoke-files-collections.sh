#!/usr/bin/env bash
# Real Files GTK, actual control activation and explicit local fixture open.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
BIN="$ROOT/target/debug/melania-files"
[[ -x "$BIN" && -n "${DISPLAY:-}" ]] || exit 3
temp="$(mktemp -d)"
out="$ROOT/reports/files-collections"
mkdir -p "$out" "$temp/home/ProgettoA/.hidden" "$temp/home/ProgettoB" "$temp/home/Esterno" "$temp/config" "$temp/runtime" "$temp/data/applications"
chmod 700 "$temp/runtime"
export HOME="$temp/home" XDG_CONFIG_HOME="$temp/config" XDG_STATE_HOME="$temp/state" XDG_RUNTIME_DIR="$temp/runtime"
export XDG_DATA_HOME="$temp/data" XDG_CACHE_HOME="$temp/cache"
export MELANIA_SMOKE_FILES_COLLECTIONS=1 GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo
export COLLECTION_TEST_RECORD="$temp/opened.txt"
# These are non-executing synthetic document fixtures. No actual user files.
printf '%%PDF-1.4\n%%test Alfa\n' >"$HOME/ProgettoA/Alfa.pdf"
printf '%%PDF-1.4\n%%test Beta\n' >"$HOME/ProgettoB/Beta.pdf"
printf 'spreadsheet fixture\n' >"$HOME/ProgettoA/Tabella.ods"
printf 'hidden\n' >"$HOME/ProgettoA/.secret.pdf"
printf 'hidden folder\n' >"$HOME/ProgettoA/.hidden/Hidden.pdf"
printf 'outside\n' >"$HOME/Esterno/Esterno.pdf"
printf 'not a supported type\n' >"$HOME/ProgettoA/Ignora.txt"
printf 'executable fixture\n' >"$HOME/ProgettoA/Eseguibile.pdf"
chmod 700 "$HOME/ProgettoA/Eseguibile.pdf"
ln -s "$HOME/Esterno/Esterno.pdf" "$HOME/ProgettoB/Link.pdf"
ln -s "$HOME/Esterno" "$HOME/ProgettoA/LinkDir"
(
  cd "$HOME"
  find ProgettoA ProgettoB Esterno -type f -print0 | sort -z | xargs -0 sha256sum
) >"$temp/before.sha"
# An actually launched, harmless MIME handler records the exact file path.
cat >"$temp/open-fixture" <<'HANDLER'
#!/usr/bin/env bash
printf '%s\n' "$1" >"$COLLECTION_TEST_RECORD"
HANDLER
chmod 700 "$temp/open-fixture"
cat >"$XDG_DATA_HOME/applications/melania-collection-proof.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Melania collection test handler
Exec=$temp/open-fixture %f
MimeType=application/pdf;
NoDisplay=true
Terminal=false
DESKTOP
update-desktop-database "$XDG_DATA_HOME/applications"
gio mime application/pdf melania-collection-proof.desktop >/dev/null
state="$XDG_STATE_HOME/melania/files-collections/definitions.v1"
pid='' wid='' log=''
cleanup(){
  if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null||true;wait "$pid" 2>/dev/null||true;fi
  cp "$state" "$out/definition-state.txt" 2>/dev/null||true
  rm -rf "$temp"
}
trap cleanup EXIT
fail(){ echo "FAIL: $*" >&2; [[ -n "$log" ]]&&cat "$log" >&2||true;scrot -z -o "$out/failure.png"||true;exit 1; }
marker(){
  local value="$1" before="${2:-0}"
  for _ in $(seq 1 100);do
    [[ "$(grep -Fc "$value" "$log"||true)" -gt "$before" ]]&&return
    sleep .12
  done
  fail "Missing real marker $value"
}
start(){
  local stage="$1";log="$out/$stage.log"
  "$BIN" 'melania-collections:///' >"$log" 2>&1 &
  pid=$!
  for _ in $(seq 1 120);do
    kill -0 "$pid" 2>/dev/null||fail "Files exited early"
    wid="$(xdotool search --onlyvisible --pid "$pid" --name 'Raccolte — Melania Files' 2>/dev/null|head -n1||true)"
    [[ -n "$wid" ]]&&break;sleep .1
  done
  [[ -n "$wid" ]]||fail "Real collection toplevel missing"
  xdotool windowfocus --sync "$wid"
  marker 'MELANIA_COLLECTION_DEFINITIONS count='
  sleep .25
}
control(){
  local name="$1" window="${2:-$wid}" coord x y
  for _ in $(seq 1 80);do
    coord="$(awk -v n="$name" '$1=="MELANIA_COLLECTION_CONTROL"&&$2==n{print $3,$4}' "$log"|tail -n1)"
    [[ -n "$coord" ]]&&break;sleep .1
  done
  [[ "$coord" =~ ^[0-9]+\ [0-9]+$ ]]||fail "Missing widget $name"
  read -r x y <<<"$coord"
  xdotool mousemove --window "$window" "$x" "$y" click 1
  sleep .25
}
type_into(){
  control "$1"
  xdotool key --clearmodifiers ctrl+a
  xdotool type --clearmodifiers "$2"
}
assert_definitions(){
  python3 - "$state" "$HOME" "$1" <<'PY'
import os,stat,sys
from pathlib import Path
state=Path(sys.argv[1]); home=Path(sys.argv[2]); mode=sys.argv[3]
assert stat.S_IMODE(state.stat().st_mode)==0o600
lines=state.read_text().splitlines(); assert lines[0]=='MELANIA_FILES_COLLECTIONS_V1'
if mode=='created':
    assert len(lines)==3,lines
    ident,title,mask,*roots=lines[2].split('\t')
    assert ident=='1' and bytes.fromhex(title).decode()=='Progetto prova' and mask=='3'
    assert [Path(bytes.fromhex(r).decode()) for r in roots]==[home/'ProgettoA',home/'ProgettoB']
else: assert len(lines)==2,lines
assert all(x not in state.read_text() for x in ('Alfa.pdf','Beta.pdf','Tabella.ods'))
PY
}
start create
grep -Fqx 'MELANIA_COLLECTION_DEFINITIONS count=0' "$log"||fail "Not initially empty"
[[ ! -e "$state" ]]||fail "Opened page persisted unrequested definitions"
! grep -q '^MELANIA_COLLECTION_RENDER' "$log"||fail "Automatic scan despite no selection"
control new
type_into name 'Progetto prova'
type_into root0 "$HOME/ProgettoA"
type_into root1 "$HOME/ProgettoB"
control sheets
scrot -z -o "$out/create-collection.png"
control save
marker 'MELANIA_COLLECTION_DEFINITIONS count=1'
marker 'MELANIA_COLLECTION_RENDER count=3 limited=false unavailable=0'
assert_definitions created
sleep .4
scrot -z -o "$out/matched-files.png"
control row0
control open
marker 'MELANIA_COLLECTION_FILE_OPENED'
for _ in $(seq 1 60);do [[ -s "$COLLECTION_TEST_RECORD" ]]&&break;sleep .1;done
[[ "$(cat "$COLLECTION_TEST_RECORD")" == "$HOME/ProgettoA/Alfa.pdf" ]]||fail "Handler did not receive selected file"
# Reopening the exact same virtual page in a fresh process must load the
# saved definition without automatically scanning an unselected collection.
kill "$pid";wait "$pid" 2>/dev/null||true;pid=''
start reload
grep -Fqx 'MELANIA_COLLECTION_DEFINITIONS count=1' "$log"||fail "Definition not persisted"
! grep -q '^MELANIA_COLLECTION_RENDER' "$log"||fail "Unselected definition scanned"
control chooser
xdotool key --clearmodifiers Home Down Return
marker 'MELANIA_COLLECTION_RENDER count=3 limited=false unavailable=0'
control remove
dialog=''
for _ in $(seq 1 60);do
  dialog="$(xdotool search --onlyvisible --name '^Rimuovi raccolta$' 2>/dev/null|head -n1||true)"
  [[ -n "$dialog" && "$dialog" != "$wid" ]]&&break;sleep .1
done
[[ -n "$dialog" && "$dialog" != "$wid" ]]||fail "No removal confirmation"
xdotool windowfocus --sync "$dialog"
control confirm "$dialog"
marker 'MELANIA_COLLECTION_DEFINITIONS count=0'
assert_definitions removed
(
  cd "$HOME"
  sha256sum --check "$temp/before.sha"
) ||fail "Source file changed during virtual view removal"
scrot -z -o "$out/removed-collection.png"
echo 'MELANIA_FILES_COLLECTIONS_REAL=PASS'|tee "$out/result.log"
