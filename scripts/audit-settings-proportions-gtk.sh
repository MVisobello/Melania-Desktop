#!/usr/bin/env bash
# Real, isolated GTK Settings proportions at laptop, compact and larger sizes.
# Build first: cargo build -p melania-settings. No host configuration is changed.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"
bin="$(realpath "${MELANIA_SETTINGS_TEST_BIN:-target/debug/melania-settings}")"
test -x "$bin" || { echo "Build melania-settings first" >&2; exit 1; }
for executable in dbus-run-session xvfb-run Xvfb scrot python3 xdotool; do
  command -v "$executable" >/dev/null || { echo "Missing visual audit dependency: $executable" >&2; exit 1; }
done
out="${MELANIA_SETTINGS_TEST_REPORTS:-$root/reports/settings-proportions}"
mkdir -p "$out"
out="$(realpath "$out")"
run_dir="$(mktemp -d)"
cleanup() { rm -rf -- "$run_dir"; }
trap cleanup EXIT
# Test the approved artwork rather than a generic fallback theme.
python3 tools/build_melania_fluent_themes.py --output "$run_dir/bundle/icons" > "$out/icons-build.log"
export MELANIA_BUNDLE_DATA_DIR="$run_dir/bundle"

# Main two-column design fits at 1024×600 in every original theme. On a
# narrower display, the menu starts collapsed but remains available (Ctrl+B).
for scenario in '1280x800 aero' '1024x600 aero' '1024x600 light' '1024x600 dark' '800x600 aero'; do
  read -r size theme <<< "$scenario"
  export AUDIT_WIDTH="${size%x*}" AUDIT_HEIGHT="${size#*x}" AUDIT_THEME="$theme" AUDIT_REPORTS="$out" AUDIT_BIN="$bin"
  export XDG_CONFIG_HOME="$run_dir/$size-$theme/config" XDG_DATA_HOME="$run_dir/$size-$theme/data" MELANIA_ROOT="$root"
  mkdir -p "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME"
  case "$theme" in
    light) dark=false; aero=false; icon=Melania-Fluent-Light ;;
    dark) dark=true; aero=false; icon=Melania-Fluent-Dark ;;
    aero) dark=false; aero=true; icon=Melania-Fluent-Light ;;
  esac
  printf 'dark_mode=%s\naero_glass=%s\nicon_theme=%s\n' "$dark" "$aero" "$icon" > "$XDG_CONFIG_HOME/melania/settings.conf"
  export GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none MELANIA_SETTINGS_LAYOUT_AUDIT=1 MELANIA_SETTINGS_AUDIT=1
  dbus-run-session -- xvfb-run -a -s "-screen 0 ${size}x24" bash -euc '
    log="$AUDIT_REPORTS/${AUDIT_WIDTH}x${AUDIT_HEIGHT}-$AUDIT_THEME.log"
    "$AUDIT_BIN" system > "$log" 2>&1 &
    pid=$!
    trap "kill $pid 2>/dev/null || true; wait $pid 2>/dev/null || true" EXIT
    wait_page() {
      local page="$1"
      for attempt in $(seq 1 80); do
        kill -0 "$pid" || { cat "$log"; return 1; }
        local line
        line=$(grep "^MELANIA_SETTINGS_LAYOUT page=$page " "$log" | tail -n 1 || true)
        if [[ "$line" == *"headings=1 "* && "$line" != *"viewport=0x"* ]]; then
          printf "%s\n" "$line"
          return 0
        fi
        sleep 0.15
      done
      cat "$log"; echo "Page allocation not ready: $page" >&2; return 1
    }
    capture() {
      local page="$1" suffix="${2:-}"
      local path="$AUDIT_REPORTS/${AUDIT_WIDTH}x${AUDIT_HEIGHT}-$AUDIT_THEME-$page$suffix.png"
      scrot -o -q 92 "$path"
      python3 - "$path" <<"PY"
import os,sys
from PIL import Image,ImageStat
image=Image.open(sys.argv[1]).convert("RGB")
assert image.size==(int(os.environ["AUDIT_WIDTH"]),int(os.environ["AUDIT_HEIGHT"])), image.size
assert max(ImageStat.Stat(image).stddev)>7, "blank GTK frame"
PY
    }
    for page in system appearance xfce-panel xfce-desktop; do
      "$AUDIT_BIN" "$page" >/dev/null 2>&1
      geometry=$(wait_page "$page")
      python3 - "$geometry" "$page" <<"PY"
import os,re,sys
line,page=sys.argv[1:]
m=re.search(r"window=(\d+)x(\d+) sidebar=(\d+) viewport=(\d+)x(\d+) headings=(\d+) hscroll=(\d+) vscroll=(\d+)",line)
assert m,line
width,height,sidebar,view_width,view_height,headings,hscroll,vscroll=map(int,m.groups())
assert 0<width<=int(os.environ["AUDIT_WIDTH"]),line
assert 0<height<=int(os.environ["AUDIT_HEIGHT"]),line
assert view_width>0 and view_height>0 and headings==1,line
if int(os.environ["AUDIT_WIDTH"])>=1024:
    assert 180<=sidebar<=290,line
    if page in ("system","appearance"):
        assert hscroll<=2,line
else:
    assert sidebar<=2,line
print("PASS",page,line)
PY
      capture "$page"
    done
    if [ "$AUDIT_WIDTH" -lt 1000 ]; then
      window=$(xdotool search --name "Melania.*Impostazioni" | head -n 1)
      xdotool windowfocus --sync "$window"
      xdotool key ctrl+b
      opened=false
      for attempt in $(seq 1 30); do
        if grep -Eq "^MELANIA_SETTINGS_LAYOUT page=xfce-desktop .* sidebar=[1-9][0-9]{2} " "$log"; then opened=true; break; fi
        sleep 0.2
      done
      test "$opened" = true || { cat "$log"; echo "Ctrl+B failed" >&2; exit 1; }
      capture xfce-desktop -menu-open
      xdotool key ctrl+b
      sleep 0.6
      grep "^MELANIA_SETTINGS_LAYOUT page=xfce-desktop " "$log" | tail -n 1 | grep -Eq " sidebar=[01] "
    fi
    if grep -E "Theme parser error|Gtk-CRITICAL|panicked at" "$log"; then
      echo "GTK visual audit reported an error" >&2; exit 1
    fi
  '
done
printf 'PASS: actual GTK screenshots and allocations in %s\n' "$out"
