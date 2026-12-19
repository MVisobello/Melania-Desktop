"""Read-only session-picker proof except one GUI click on the synthetic Debian VM."""
import json
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

qmp, out = map(Path, sys.argv[1:])
before = out / "provisioned-debian-greeter.ppm"
after = out / "debian-session-picker.ppm"

def read_ppm(path):
    raw = path.read_bytes()
    header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\n", raw)
    if header is None:
        raise ValueError("unexpected QMP PPM header")
    w, h = map(int, header.groups())
    data = raw[header.end():]
    if len(data) != 3 * w * h:
        raise ValueError("unexpected QMP PPM frame length")
    return w, h, data

def ocr(path, crop=None, psm="11"):
    w, h, data = read_ppm(path)
    if crop:
        a, b, c, d = crop
        x1, y1, x2, y2 = (round(a*w), round(b*h), round(c*w), round(d*h))
        rows = [data[3*(y*w+x1):3*(y*w+x2)] for y in range(y1, y2)]
        if psm == "6":
            rows = [b"".join(row[i:i+3]*2 for i in range(0,len(row),3)) for row in rows]
            rows = [row for line in rows for row in (line,line)]
            pixels, dx, dy = b"".join(rows), 2*(x2-x1), 2*(y2-y1)
        else:
            pixels, dx, dy = b"".join(rows), x2-x1, y2-y1
    else:
        pixels, dx, dy = data, w, h
    img = f"P6\n{dx} {dy}\n255\n".encode() + pixels
    return subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", psm],
        input=img, stderr=subprocess.DEVNULL, timeout=20,
    ).decode(errors="replace").lower()

def selections(path):
    s = ocr(path, (0.52, 0, 1, 0.55), "6")
    return bool(re.search(r"melania\s+native", s) and re.search(r"melania\s+labw[ce]", s))

w, h, _ = read_ppm(before)
start = ocr(before, (0.425, 0.462, 0.777, 0.575), "6")
if not (abs(w / h - 1.6) < 0.02 and "password" in start and "log in" in start):
    raise SystemExit("TRIXIE_QA_PICKER_START_FRAME_NOT_RECOGNIZED")
if selections(before):
    raise SystemExit("TRIXIE_QA_PICKER_UNEXPECTEDLY_ALREADY_OPEN")
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
    peer.settimeout(10)
    peer.connect(str(qmp))
    f = peer.makefile("rwb")
    assert "QMP" in json.loads(f.readline())

    def execute(command, **args):
        f.write((json.dumps({"execute": command, "arguments": args}) + "\n").encode())
        f.flush()
        for line in f:
            message = json.loads(line)
            if "event" in message:
                continue
            if "return" not in message:
                raise RuntimeError(f"QMP {command} failed")
            return message["return"]
        raise EOFError("QMP closed")

    execute("qmp_capabilities")
    execute("input-send-event", events=[
        {"type": "abs", "data": {"axis": "x", "value": round(32767 * 702 / 800)}},
        {"type": "abs", "data": {"axis": "y", "value": round(32767 * 7 / 500)}},
    ])
    time.sleep(0.3)
    for pressed in (True, False):
        execute("input-send-event", events=[
            {"type": "btn", "data": {"down": pressed, "button": "left"}},
        ])
    for _ in range(5):
        time.sleep(1)
        execute("screendump", filename=str(after))
        if selections(after):
            print("MELANIA_TRIXIE_GUI_PICKER_NATIVE_AND_LABWC_VISIBLE=true")
            break
    else:
        raise SystemExit("TRIXIE_QA_PICKER_LABELS_NOT_RECOGNIZED")
