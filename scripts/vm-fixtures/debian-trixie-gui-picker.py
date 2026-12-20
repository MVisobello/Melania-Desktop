"""Read-only session-picker proof except one GUI click on the synthetic Debian VM."""
import json
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

qmp, out, fixture_password = map(Path, sys.argv[1:4])
mode = sys.argv[4] if len(sys.argv) == 5 else "native"
if mode not in {"native", "labwc"}:
    raise SystemExit("TRIXIE_QA_PICKER_UNEXPECTED_SESSION_MODE")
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

def ocr(path, crop=None, psm="11", *, keep_crop=None):
    w, h, data = read_ppm(path)
    if crop:
        a, b, c, d = crop
        x1, y1, x2, y2 = (round(a*w), round(b*h), round(c*w), round(d*h))
        rows = [data[3*(y*w+x1):3*(y*w+x2)] for y in range(y1, y2)]
        if psm in {"6", "7"}:
            rows = [b"".join(row[i:i+3]*2 for i in range(0,len(row),3)) for row in rows]
            rows = [row for line in rows for row in (line,line)]
            pixels, dx, dy = b"".join(rows), 2*(x2-x1), 2*(y2-y1)
        else:
            pixels, dx, dy = b"".join(rows), x2-x1, y2-y1
    else:
        pixels, dx, dy = data, w, h
    img = f"P6\n{dx} {dy}\n255\n".encode() + pixels
    if keep_crop is not None:
        keep_crop.write_bytes(img)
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

    # Verified menu geometry on the stock GTK greeter, 1280×800.
    # Do not type unless both expected labels and the login form were observed.
    def click(x, y):
        execute("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": round(32767 * x / 800)}},
            {"type": "abs", "data": {"axis": "y", "value": round(32767 * y / 500)}},
        ])
        time.sleep(0.25)
        for down in (True, False):
            execute("input-send-event", events=[
                {"type": "btn", "data": {"down": down, "button": "left"}},
            ])

    def send_key(char, hold_ms=110, pause=0.20):
        # QEMU holds the virtual key down before releasing it. Separate
        # immediate down/up events can be too brief in a busy TCG guest.
        execute("send-key", keys=[{"type": "qcode", "data": char}],
                **{"hold-time": hold_ms})
        time.sleep(pause)

    def type_fixture(chars, hold_ms=110, pause=0.20):
        for char in chars:
            send_key(char, hold_ms, pause)

    if (w, h) != (1280, 800):
        raise SystemExit("TRIXIE_QA_GUI_LOGIN_UNEXPECTED_GEOMETRY")
    menu = ocr(after, (0.78, 0.02, 1, 0.21), "6")
    if not (re.search(r"melania\s+labw[ce].*fallback", menu) and
            re.search(r"melania\s+native.*acceptance", menu)):
        raise SystemExit("TRIXIE_QA_GUI_LOGIN_LABELS_NOT_RECOGNIZED")
    click(704, 53 if mode == "native" else 38)
    time.sleep(0.5)
    click(409, 224)
    time.sleep(0.4)
    if mode == "labwc":
        # GTK greeter can remember the previous username after logout.
        execute("send-key", keys=[{"type": "qcode", "data": key}
                                  for key in ("ctrl", "a")], **{"hold-time": 110})
        time.sleep(0.25)
        send_key("backspace")
    # A public, deterministic key sequence validates the hex key path
    # using the visible username field, before any credential is read.
    # This never submits the probe as a login attempt.
    probe = "a2b3c4d5e6f7"
    user_frame = out / ".qa-username-before-password.ppm"
    def normalized_username():
        execute("screendump", filename=str(user_frame))
        return re.sub(r"[^a-z0-9]", "",
                      ocr(user_frame, (0.466, 0.437, 0.610, 0.464), "7").strip())
    try:
        type_fixture(probe, hold_ms=180, pause=0.35)
        for _ in range(3):
            time.sleep(0.35)
            if normalized_username() == probe:
                print("MELANIA_TRIXIE_GUI_PUBLIC_HEX_PROBE_VERIFIED=true")
                break
        else:
            raise SystemExit("TRIXIE_QA_GUI_PUBLIC_HEX_PROBE_NOT_VERIFIED")
        for _ in probe:
            send_key("backspace")
        time.sleep(0.35)
        if normalized_username():
            raise SystemExit("TRIXIE_QA_GUI_PUBLIC_HEX_PROBE_NOT_CLEARED")
    finally:
        user_frame.unlink(missing_ok=True)
    type_fixture("debianqa")
    # Verify the actual username with a temporary pre-secret frame.
    try:
        for _ in range(3):
            time.sleep(0.35)
            execute("screendump", filename=str(user_frame))
            visible_user = ocr(user_frame, (0.466, 0.437, 0.610, 0.464), "7",
                               keep_crop=out / "debian-username-field-before-secret.ppm")
            if re.sub(r"[^a-z0-9]", "", visible_user.strip()) in {"debianqa", "debianq4", "debianga"}:
                print("MELANIA_TRIXIE_GUI_USERNAME_VERIFIED=true")
                break
        else:
            raise SystemExit("TRIXIE_QA_GUI_USERNAME_NOT_VERIFIED")
    finally:
        user_frame.unlink(missing_ok=True)
    # Persist only the username-only crop when the test stops at that
    # challenge; on success remove it before reading the fixture secret.
    (out / "debian-username-field-before-secret.ppm").unlink(missing_ok=True)
    click(409, 249)
    # Allow the GTK greeter to process any authentication prompt transition
    # before dispatching the first key. No post-secret framebuffer captures.
    time.sleep(2.0)
    secret = fixture_password.read_text().strip()
    if not re.fullmatch(r"[a-f0-9]{32}", secret):
        raise SystemExit("TRIXIE_QA_GUI_LOGIN_INVALID_FIXTURE")
    # Deliberately serialize the disposable passphrase on slow TCG.
    type_fixture(secret, hold_ms=180, pause=0.35)
    del secret
    # The disposable password is never printed, passed via argv, or captured.
    time.sleep(0.5)
    click(471, 278)
    print("MELANIA_TRIXIE_GUI_NATIVE_LOGIN_SUBMITTED=true" if mode == "native"
          else "MELANIA_TRIXIE_GUI_LABWC_LOGIN_SUBMITTED=true")
