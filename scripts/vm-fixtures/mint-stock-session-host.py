#!/usr/bin/env python3
"""Drive only the packaged test VM via its real LightDM graphical controls."""
import csv
import io
import json
import subprocess
import re
import socket
import sys
import time
from pathlib import Path

qmp_path, serial, directory, password = map(Path, sys.argv[1:])
credential = password.read_text().strip()
if not re.fullmatch(r"[abcdefghijkmnopqrstuvwxyz23456789]{20}", credential):
    raise SystemExit("invalid disposable credential format")

def wait_for(marker, limit):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        lines = serial.read_bytes().splitlines() if serial.exists() else ()
        if marker.encode() in lines:
            return
        if any(s.startswith((b"MELANIA_QEMU_LIGHTDM_STOCK_FAIL=",
                             b"MINT_QA_FIRSTBOOT_FAILED")) for s in lines):
            raise RuntimeError("guest reported a failed stock LightDM phase")
        time.sleep(.25)
    raise TimeoutError(f"no guest receipt: {marker}")

def login(mode):
    time.sleep(2)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as monitor:
        monitor.settimeout(4)
        monitor.connect(str(qmp_path))
        f = monitor.makefile("rwb")
        if "QMP" not in json.loads(f.readline()):
            raise RuntimeError("invalid QMP server")
        def qmp(command, **args):
            f.write(json.dumps({"execute":command,"arguments":args}).encode()+b"\n")
            f.flush()
            while True:
                result = json.loads(f.readline())
                if "event" in result:
                    continue
                if "return" not in result:
                    raise RuntimeError(f"QMP {command} failed")
                return result["return"]
        def dump(name, private=False):
            path = (qmp_path.parent if private else directory) / f"{mode}-{name}.ppm"
            qmp("screendump", filename=str(path.resolve()))
            signature, dimensions, maxval, rgb = path.read_bytes().split(b"\n", 3)
            if (signature, dimensions, maxval, len(rgb)) != (b"P6", b"1280 800", b"255", 1280*800*3):
                raise RuntimeError(f"{mode}: unexpected greeter frame")
            return path
        def click(x, y):
            mouse = [{"type":"abs","data":{"axis":a,"value":round(v*32767/(size-1))}}
                     for a,v,size in (("x",x,1280),("y",y,800))]
            qmp("input-send-event", events=mouse)
            time.sleep(.25)
            for down in (True, False):
                qmp("input-send-event", events=[{"type":"btn","data":{"button":"left","down":down}}])
                time.sleep(.12)
        qmp("qmp_capabilities")
        def words(frame):
            tsv = subprocess.check_output(
                ["tesseract", str(frame), "stdout", "--psm", "3", "tsv"],
                text=True, stderr=subprocess.DEVNULL, timeout=20)
            return list(csv.DictReader(io.StringIO(tsv), delimiter="\t"))
        def anchors(frame):
            def find(label, lo, hi):
                points = []
                for item in words(frame):
                    if item.get("level") != "5" or re.sub(r"[^a-z]", "", item["text"].casefold()) not in label:
                        continue
                    x, y, w, h = (int(item[k]) for k in ("left", "top", "width", "height"))
                    if 65 <= x < 340 and lo <= y < hi:
                        points.append((x + w // 2, y + h // 2))
                return points
            account = find({"mintqa"}, 290, 430)
            password = find({"password"}, 360, 480)
            if len(account) != 1 or len(password) != 1 or not 20 <= password[0][1] - account[0][1] <= 105:
                raise ValueError("Mint account and password prompt not unambiguous")
            return account[0], password[0]
        def press(key):
            qmp("send-key", keys=[{"type":"qcode","data":key}], **{"hold-time":90})
            time.sleep(.14)
        deadline = time.monotonic() + 85
        while True:
            try:
                account, _ = anchors(dump("before"))
                break
            except ValueError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(2)
        helper = Path(__file__).with_name("mint-greeter-choice.py")
        def locate(path, choice):
            result = subprocess.run(
                [sys.executable, str(helper), str(path), choice, "68", "210", "605", "720"],
                text=True, capture_output=True, timeout=25)
            return tuple(map(int, result.stdout.split())) if result.returncode == 0 else ()
        # Slick Greeter places the badge to the right of the named user
        # row. Never submit the password unless both exact session rows
        # were visible in the same frame and we selected the requested one.
        for x in (404, 398, 415):
            click(x, account[1])
            time.sleep(1.0)
            menu = dump(f"menu-{x}")
            selected = locate(menu, mode)
            other = locate(menu, "labwc" if mode == "native" else "native")
            if len(selected) == len(other) == 2 and selected != other:
                click(*selected)
                time.sleep(1.0)
                final = dump("selected")
                if locate(final, mode) or locate(final, "labwc" if mode == "native" else "native"):
                    raise RuntimeError("session menu did not close on selection")
                _, field = anchors(final)
                def entry_pixels(path, x, y):
                    pixels = path.read_bytes().split(b"\n", 3)[3]
                    return b"".join(pixels[(r*1280+x-31)*3:(r*1280+x+125)*3]
                                    for r in range(y-11, y+12))

                x, y = field
                # Click the visible entry and capture its settled baseline.
                # Exclude the blinking caret at the left of the placeholder.
                click(x + 70, y)
                time.sleep(.65)
                initial = qmp_path.parent / f"{mode}-local-only-baseline.ppm"
                try:
                    dump("local-only-baseline", private=True)
                    pre_input = entry_pixels(initial, x, y)
                finally:
                    initial.unlink(missing_ok=True)
                for key in credential:
                    press(key)
                # A QEMU screendump can precede the greeter redraw. Wait for
                # the password field, never the rest of the screen, to react.
                feedback = False
                deadline = time.monotonic() + 5.0
                while time.monotonic() < deadline:
                    time.sleep(.25)
                    filled = qmp_path.parent / f"{mode}-local-only-input.ppm"
                    try:
                        dump("local-only-input", private=True)
                        changed = sum(a != b for a, b in zip(pre_input, entry_pixels(filled, x, y)))
                    finally:
                        filled.unlink(missing_ok=True)
                    if changed >= 80:
                        feedback = True
                        break
                if not feedback:
                    raise RuntimeError(f"{mode}: no visible response in the password field after redraw wait")
                press("ret")
                print(f"MINT_STOCK_HOST_SUBMITTED={mode}", flush=True)
                time.sleep(8)
                try:
                    raw = dump("local-only-after", private=True)
                except RuntimeError:
                    (qmp_path.parent / f"{mode}-local-only-after.ppm").unlink(missing_ok=True)
                    return
                try:
                    magic, dimensions, maxval, pixels = raw.read_bytes().split(b"\n", 3)
                    pixels = bytearray(pixels)
                    # Hide the left login card and any characters the greeter
                    # may still be showing. No original frame is published.
                    for row in range(320,490):
                        start = (row*1280+64)*3
                        pixels[start:start+400*3] = bytes(400*3)
                    (directory / f"{mode}-after-submission-redacted.ppm").write_bytes(
                        b"\n".join((magic, dimensions, maxval)) + b"\n" + pixels)
                finally:
                    raw.unlink(missing_ok=True)
                return
            press("esc")
            time.sleep(.4)
            anchors(dump("reset"))
        raise RuntimeError(f"{mode}: both expected Mint session labels were not visible")

wait_for("MINT_QA_FIRSTBOOT_COMPLETE", 15)
login("native")
wait_for("MINT_LIGHTDM_NATIVE_SESSION_RETIRED=true", 420)
login("labwc")
wait_for("MINT_LIGHTDM_TWO_MANUAL_SESSIONS_RETIRED=true", 420)
wait_for("MINT_LIGHTDM_TEST_ENTRIES_REMOVED=true", 45)
