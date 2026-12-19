#!/usr/bin/env python3
"""Sample the disposable installer's screen without dumping serial or credentials."""
import json
import os
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

qmp, out = map(Path, sys.argv[1:3])
pid = int(sys.argv[3])
def running():
    try:
        # A terminated process may briefly be a zombie until the shell reaps it.
        status = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        return status != "Z"
    except FileNotFoundError:
        return False

def confirmed_us_keyboard(frame):
    signature, size, maxval, pixels = frame.read_bytes().split(b"\n", 3)
    if (signature, size, maxval, len(pixels)) != (b"P6", b"1280 800", b"255", 1280*800*3):
        return False
    def crop_read(x, y, w, h):
        crop = b"".join(pixels[(r*1280+x)*3:(r*1280+x+w)*3] for r in range(y,y+h))
        data = f"P6\n{w} {h}\n255\n".encode() + crop
        try:
            return subprocess.check_output(
                ["tesseract", "stdin", "stdout", "--psm", "7"], input=data,
                stderr=subprocess.DEVNULL, timeout=16).decode().strip()
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            return ""
    return (crop_read(15,84,255,24) == "Configuring keyboard-configuration" and
            crop_read(20,171,130,24) == "English (US)" and
            crop_read(1164,758,105,28) == "Continue")

for _ in range(90):
    if qmp.exists():
        break
    if not running():
        raise SystemExit("installer exited before QMP was available")
    time.sleep(1)

phases = (
    ("keyboard_layout", r"\bconfiguring keyboard-configuration\b"),
    ("apt", r"\b(configure the package manager|apt configuration|choose a mirror)\b"),
    ("network", r"\b(configure the network|network autoconfiguration|select a network interface)\b"),
    ("disk", r"\b(partition disks|guided partitioning|write the changes to disks|partitioning method|select disk to partition)\b"),
    ("boot_console", r"\b(qemu dvd-rom|drm.*initialized virtio|fbcon.*virtio)\b"),
    ("packages", r"\b(select and install software|installing the base system|retrieving file)\b"),
    ("failure_prompt", r"\b(installation step failed|failed to download|no kernel modules were found)\b"),
    ("menu", r"\b(debian installer main menu|debian gnu/linux installer)\b"),
    ("end", r"\b(finish the installation|installation complete)\b"),
)
out = out / "installer-observations"
out.mkdir()
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
    peer.settimeout(8)
    peer.connect(str(qmp))
    f = peer.makefile("rwb")
    if "QMP" not in json.loads(f.readline()):
        raise RuntimeError("invalid installer QMP greeting")
    def command(cmd, **arguments):
        f.write((json.dumps({"execute": cmd, "arguments": arguments}) + "\n").encode())
        f.flush()
        for line in f:
            message = json.loads(line)
            if "event" in message:
                continue
            if "return" not in message:
                raise RuntimeError(f"QMP {cmd} failed")
            return message["return"]
        raise EOFError("installer QMP closed")
    command("qmp_capabilities")
    started = time.monotonic()
    next_sample = 0
    last_phase, repeat = None, 0
    keyboard_confirmed = False
    while running():
        elapsed = int(time.monotonic() - started)
        if elapsed < next_sample:
            time.sleep(3)
            continue
        next_sample = elapsed + (45 if elapsed < 400 else 120)
        frame = out / "latest.ppm"
        try:
            command("screendump", filename=str(frame))
        except (BrokenPipeError, EOFError, ConnectionResetError) as exc:
            time.sleep(2)
            if not running():
                break
            raise exc
        try:
            visible = subprocess.check_output(
                ["tesseract", str(frame), "stdout", "--psm", "6"],
                stderr=subprocess.DEVNULL, text=True, timeout=16)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            visible = ""
        phase = next((name for name, pattern in phases if re.search(pattern, visible, re.I)), "unclassified")
        print(f"TRIXIE_INSTALLER_OBSERVED phase={phase} elapsed={elapsed}s", flush=True)
        if phase == "keyboard_layout" and not keyboard_confirmed and confirmed_us_keyboard(frame):
            # One continuation only, on the exact known selected group and label.
            x, y = 1216, 774
            axes = [{"type":"abs", "data":{"axis":a, "value":round(at*32767/(length-1))}}
                    for a, at, length in (("x", x, 1280), ("y", y, 800))]
            command("input-send-event", events=axes)
            time.sleep(.25)
            for down in (True, False):
                command("input-send-event", events=[{"type":"btn","data":{"button":"left","down":down}}])
                time.sleep(.15)
            keyboard_confirmed = True
            print("MELANIA_TRIXIE_US_KEYBOARD_CONFIRMED_BY_GUI=true", flush=True)
        if phase != last_phase or elapsed < 180:
            # The installer only receives a generated hash, never typed
            # credentials. The serial stream is deliberately not retained.
            (out / f"{elapsed:04d}-{phase}.ppm").write_bytes(frame.read_bytes())
        repeat = repeat + 1 if phase == last_phase else 1
        last_phase = phase
        if phase == "keyboard_layout" and repeat >= 5:
            raise SystemExit("installer did not move past the verified keyboard prompt")
        if phase == "failure_prompt" and repeat >= 3:
            raise SystemExit("installer error prompt persisted")
        if phase == "boot_console" and repeat >= 4 and elapsed >= 240:
            raise SystemExit("installer display remained on kernel text")
        if elapsed >= 4500:
            raise SystemExit("installer did not exit within 75 minutes")
