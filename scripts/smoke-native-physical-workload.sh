#!/usr/bin/env bash
# Real headless Wayland protocol smoke of the external workload only.
# No DRM device, native session, or physical measurement is attempted.
set -Eeuo pipefail
[[ $# == 1 ]] || exit 2
workload="$(realpath -e "$1")"
src="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
pid=
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
install -d -m 0700 "$tmp/runtime"
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$tmp/runtime"
weston --backend=headless-backend.so --use-pixman --no-config --socket=melania-workload-smoke \
    --idle-time=0 --width=1280 --height=800 --log="$tmp/weston.log" &
pid=$!
for ((i=0;i<100;i++)); do
    [[ -S "$XDG_RUNTIME_DIR/melania-workload-smoke" ]] && break
    kill -0 "$pid" 2>/dev/null || { cat "$tmp/weston.log"; exit 1; }
    sleep .1
done
[[ -S "$XDG_RUNTIME_DIR/melania-workload-smoke" ]]
WAYLAND_DISPLAY=melania-workload-smoke timeout 20s "$workload" 5 30 "$tmp/callbacks.csv" || { cat "$tmp/weston.log"; exit 1; }
python3 - "$src/native-physical-workload-metrics.py" "$tmp/callbacks.csv" <<'PY'
import importlib.util
import pathlib
import sys
spec = importlib.util.spec_from_file_location('measure',sys.argv[1])
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
meta,times,_=m.parse(pathlib.Path(sys.argv[2]))
assert len(times)>=2 and meta['completed']==len(times)
print('MELANIA_PHYSICAL_WORKLOAD_HEADLESS_PROTOCOL_PASS=true callbacks='+str(len(times)))
PY
