#!/usr/bin/env python3
"""Check both heads of the private, disposable live-lock QEMU fixture."""
import argparse
import hashlib
import json
import re
import socket
import time
from pathlib import Path


def wait_marker(serial, marker, deadline):
    while time.monotonic() < deadline:
        if serial.exists() and marker in serial.read_text(errors="replace").splitlines():
            return
        time.sleep(0.1)
    raise RuntimeError(f"missing VM marker: {marker}")


def connect_phase(phase, path, deadline):
    """Connect before the guest starts its bounded first phase read."""
    while time.monotonic() < deadline:
        try:
            phase.connect(str(path))
            return
        except (FileNotFoundError, ConnectionRefusedError):
            time.sleep(0.05)
    raise RuntimeError("private QEMU phase socket did not become available")


def qmp_command(qmp, execute, arguments):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(8)
        conn.connect(str(qmp))
        with conn.makefile("rwb") as stream:
            if "QMP" not in json.loads(stream.readline()):
                raise RuntimeError("missing QMP greeting")
            for command in (
                {"execute": "qmp_capabilities"},
                {"execute": execute, "arguments": arguments},
            ):
                stream.write((json.dumps(command) + "\n").encode())
                stream.flush()
                for _ in range(32):
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise RuntimeError(str(reply))
                    if "return" in reply:
                        if execute == command["execute"]:
                            return reply["return"]
                        break
                else:
                    raise RuntimeError("missing QMP receipt")
def dump(qmp, path, head):
    qmp_command(qmp, "screendump", {
        "filename": str(path), "device": "melania-display", "head": head})
    data = path.read_bytes()
    header = re.match(rb"P6\s+([1-9][0-9]*)\s+([1-9][0-9]*)\s+255\n", data)
    if not header:
        raise RuntimeError("invalid QMP PPM header")
    dimensions = tuple(map(int, header.groups()))
    pixels = data[header.end():]
    if len(pixels) != dimensions[0] * dimensions[1] * 3:
        raise RuntimeError("invalid QMP pixel count")
    return dimensions, pixels


def verify_retained_panel_baseline(base, shown, panel_height):
    """Prove the installed lock baseline actually includes the retained panel."""
    if len(base) != 2 or len(shown) != 2 or base[1] != shown[1]:
        raise RuntimeError("retained panel changed the secondary desktop baseline")
    (width, height), orig = base[0]
    if (width, height) != (1280, 800) or shown[0][0] != (width, height):
        raise RuntimeError("retained panel changed the primary desktop extent")
    if not 40 <= panel_height <= 80:
        raise RuntimeError("retained panel extent is not the acknowledged taskbar band")
    pixels = shown[0][1]
    cutoff = (height - panel_height) * width * 3
    if orig[:cutoff] != pixels[:cutoff]:
        raise RuntimeError("retained panel painted outside the acknowledged taskbar band")
    if sum(orig[i:i + 3] != pixels[i:i + 3]
           for i in range(cutoff, len(orig), 3)) <= 2000:
        raise RuntimeError("retained panel not visible in installed lock baseline")


def original_b_tablet_point(heads):
    """Choose an interior point from B's known frame-12 SHM color."""
    (left_width, left_height), _ = heads[0]
    (right_width, right_height), right_pixels = heads[1]
    color = bytes((34, 222, 121))
    hits = [(i % right_width, i // right_width)
            for i in range(right_width * right_height)
            if right_pixels[i * 3:i * 3 + 3] == color]
    if not hits:
        raise RuntimeError("original window B is not visible on the right head")
    x = (min(p[0] for p in hits) + max(p[0] for p in hits)) // 2
    y = (min(p[1] for p in hits) + max(p[1] for p in hits)) // 2
    if not (5 <= x < right_width - 5 and 5 <= y < right_height - 5 and
            all(right_pixels[(row * right_width + col) * 3:
                             (row * right_width + col) * 3 + 3] == color
                for row in range(y - 5, y + 6) for col in range(x - 5, x + 6))):
        raise RuntimeError("B did not contain the input probe point")
    return ((left_width + x) * 32767 // (left_width + right_width - 1),
            y * 32767 // (max(left_height, right_height) - 1))


def qmp_input(qmp, *events):
    qmp_command(qmp, "input-send-event", {"events": list(events)})


def select_original_b(qmp, point):
    qmp_input(qmp, *({"type": "abs", "data": {"axis": axis, "value": value}}
                     for axis, value in zip(("x", "y"), point)))
    for down in (True, False):
        qmp_input(qmp, {"type": "btn", "data": {"down": down, "button": "left"}})


def key_edge(qmp, name, down):
    qmp_input(qmp, {"type": "key", "data": {"down": down,
              "key": {"type": "qcode", "data": name}}})


def press_key(qmp, name, edge_delay=0):
    for down in (True, False):
        key_edge(qmp, name, down)
        if edge_delay:
            time.sleep(edge_delay)


def type_credential(qmp, secret, *, edge_delay=0.040):
    # QMP errors can echo arguments. Keep all such details outside reports.
    try:
        # A QMP reply acknowledges the host event, not guest USB polling.
        # Space each edge in this credential-only path so the virtual HID
        # can present it before the opposite edge or the next character.
        for scalar in secret:
            press_key(qmp, chr(scalar), edge_delay=edge_delay)
        press_key(qmp, "ret", edge_delay=edge_delay)
    except (OSError, ValueError, RuntimeError):
        raise RuntimeError("private QMP password delivery failed") from None


def timed_ordinary_key(qmp, name):
    """Let QEMU schedule the release of one real emulated keyboard key."""
    qmp_command(qmp, "send-key", {
        "keys": [{"type": "qcode", "data": name}], "hold-time": 150,
    })
    # Separate virtual HID down/up reports from the next command. The
    # guest must independently receive and verify the resulting input.
    time.sleep(0.45)


def timed_ordinary_credential(qmp, secret):
    try:
        for scalar in secret:
            timed_ordinary_key(qmp, chr(scalar))
        timed_ordinary_key(qmp, "ret")
    except (OSError, ValueError, RuntimeError):
        raise RuntimeError("private QMP password delivery failed") from None


def verify_graphical_primary(size, pixels, rejected=False, expected_size=(1280, 800)):
    """Independent host 100% mask at the exact original/kept selected extent."""
    if size != expected_size or expected_size not in ((1280,800),(800,600)):
        raise RuntimeError("graphical hold has wrong primary extent")
    width, height = size
    dx, dy = (width-1280)//2, (height-800)//2
    panel, field, accent, white = (bytes(x) for x in
        ((24, 31, 44), (10, 15, 24),
         (255, 164, 164) if rejected else (138, 187, 255), (249, 250, 252)))
    ink = [0, 0, 0]
    for py in range(height):
        y = py-dy
        row = pixels[(py * width) * 3:((py + 1) * width) * 3]
        if not 338 <= y < 462:
            if any(row):
                raise RuntimeError(f"graphical hold exposed pixels outside the card at row {py}")
            continue
        if any(row[:(494+dx) * 3]) or any(row[(786+dx) * 3:]):
            raise RuntimeError(f"graphical hold exposed pixels beside the card at row {py}")
        for px in range(494+dx, 786+dx):
            x = px-dx
            rgb = row[px * 3:px * 3 + 3]
            if 518 <= x < 762 and 386 <= y < 422:
                base = field if 520 <= x < 760 and 388 <= y < 420 else accent
            else:
                base = panel
            if rgb == base:
                continue
            if rgb == white and 518 <= x < 722 and 358 <= y < 372:
                ink[0] += 1
            elif rgb == white and 530 <= x < 626 and 398 <= y < 412:
                ink[1] += 1
            elif rgb == accent and 518 <= x < 746 and 434 <= y < 448:
                ink[2] += 1
            else:
                raise RuntimeError(f"unexpected graphical pixel at {x},{y}")
    if not all(amount >= 50 for amount in ink):
        raise RuntimeError("graphical hold title, field, or status missing")


def capture_native_shell_startup(args, deadline):
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_READY=true", deadline)
    heights = re.findall(r"^MELANIA_QEMU_DM_NATIVE_SHELL_HEIGHT=([0-9]{2})$",
                         args.serial.read_text(errors="replace").replace("\r", ""), re.M)
    if len(heights) != 1 or not 40 <= int(heights[0]) <= 80:
        raise RuntimeError("installed native shell startup has no exact taskbar extent")
    panel_height = int(heights[0])
    before = [dump(args.qmp, args.report / f"native-shell-first-{head}.ppm", head)
              for head in range(2)]
    if before[0][0] != (1280, 800) or before[1][0] != (1024, 768):
        raise RuntimeError("installed native shell changed the confirmed output modes")
    primary, secondary = before[0][1], before[1][1]
    cutoff = 3 * 1280 * (800 - panel_height)
    primary_bg, secondary_bg = primary[:3], secondary[:3]
    if primary[:cutoff] != primary_bg * (cutoff // 3) or secondary != secondary_bg * (len(secondary) // 3):
        raise RuntimeError("installed shell first frame contained a window outside the panel band")
    colors = {primary[i:i+3] for i in range(cutoff, len(primary), 3)}
    changed = sum(primary[i:i+3] != primary_bg for i in range(cutoff, len(primary), 3))
    if changed < 2000 or len(colors) < 8:
        raise RuntimeError("installed shell did not draw the actual GTK panel")
    print(f"MELANIA_QEMU_DM_NATIVE_SHELL_HOST_FIRST_PIXELS_PASS=true changed={changed}", flush=True)
    return before


def capture_native_desktop_startup(args, deadline):
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_READY=true", deadline)
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_DESKTOP_STARTUP_READY=true", deadline)
    heads = [dump(args.qmp, args.report / f"native-desktop-first-{head}.ppm", head)
             for head in range(2)]
    if heads[0][0] != (1280, 800) or heads[1][0] != (1024, 768):
        raise RuntimeError("installed desktop changed the confirmed output modes")
    primary, secondary = heads[0][1], heads[1][1]
    background = bytes((20, 31, 46))
    if secondary != background * (1024 * 768):
        raise RuntimeError("desktop pixels escaped the admitted primary output")
    for x, y in ((100, 100), (1000, 100), (100, 550), (1000, 550)):
        sample = {(primary[offset:offset+3])
                  for row in range(y, y + 80)
                  for offset in range(3*(row*1280+x), 3*(row*1280+x+80), 3)}
        if len(sample) < 16:
            raise RuntimeError("installed GTK wallpaper missing in a primary-screen quadrant")
    print("MELANIA_QEMU_DM_NATIVE_DESKTOP_HOST_PIXELS_PASS=true", flush=True)
    return heads


def click_desktop_right(qmp, x, y, viewport):
    width, height = viewport
    if not (0 <= x < width and 0 <= y < height):
        raise RuntimeError("right click outside the compositor's tablet viewport")
    coords = (round(x*32767/(width-1)), round(y*32767/(height-1)))
    qmp_input(qmp, *({"type": "abs", "data": {"axis": axis, "value": value}}
                     for axis, value in zip(("x", "y"), coords)))
    for down in (True, False):
        qmp_input(qmp, {"type": "btn", "data": {"down": down, "button": "right"}})


def verify_native_desktop_context(args, before, deadline):
    geometry = re.findall(r"^MELANIA_QEMU_DM_NATIVE_DESKTOP_POINTER_VIEWPORT=(2304)x(768|800)$",
                          args.serial.read_text(errors="replace").replace("\r", ""), re.M)
    if len(geometry) != 1:
        raise RuntimeError("missing or ambiguous exact tablet viewport")
    viewport = tuple(map(int, geometry[0]))
    # A click on a different physical output must not reach this role.
    click_desktop_right(args.qmp, 1640, 175, viewport)
    time.sleep(0.35)
    wrong = [dump(args.qmp, args.report / f"native-desktop-away-{head}.ppm", head)
             for head in range(2)]
    if wrong != before:
        raise RuntimeError("another output's right-click changed the proved desktop")
    click_desktop_right(args.qmp, 460, 175, viewport)
    limit = min(deadline, time.monotonic() + 8.0)
    while time.monotonic() < limit:
        primary = dump(args.qmp, args.report / "native-desktop-context-0.ppm", 0)
        if primary != before[0]:
            break
        time.sleep(0.08)
    else:
        raise RuntimeError("no retained GTK context frame after the right click")
    secondary = dump(args.qmp, args.report / "native-desktop-context-1.ppm", 1)
    if secondary != before[1] or primary[0] != (1280, 800):
        raise RuntimeError("desktop context menu changed an unrelated output")
    base, current = before[0][1], primary[1]
    changed = [i for i in range(1280*800) if base[3*i:3*i+3] != current[3*i:3*i+3]]
    if len(changed) < 6000 or any(not (440 <= i%1280 <= 820 and 155 <= i//1280 <= 650)
                                  for i in changed):
        raise RuntimeError("desktop context did not stay in its expected primary-screen extent")
    print("MELANIA_QEMU_DM_NATIVE_DESKTOP_HOST_CONTEXT_PASS=true", flush=True)


def start_visual_delta(before, current, *, opened):
    """Check isolated Start and the launcher as two different pixel regions."""
    if before[0] != (1280, 800) or current[0] != before[0]:
        raise RuntimeError("mode changed during Start")
    base, now = before[1], current[1]
    if len(base) != 1280 * 800 * 3 or len(now) != len(base):
        raise RuntimeError("incomplete Start capture")
    menu = launcher = 0
    for i in range(1280*800):
        at = 3*i
        if base[at:at+3] == now[at:at+3]:
            continue
        x, y = i%1280, i//1280
        # The real round button, including its 2px Aero highlight edge,
        # is below the menu. Never exempt any other taskbar pixels.
        if x < 66 and y >= 740:
            launcher += 1
        elif opened and 3 <= x <= 529 and 295 <= y < 740:
            menu += 1
        else:
            return None
    if opened and menu < 9000:
        return None
    return (menu, launcher)


def native_start_clicker(args):
    """Use only the viewport witnessed by the active installed compositor."""
    lines = args.serial.read_text(errors="replace").replace("\r", "")
    reports = re.findall(r"^MELANIA_QEMU_DM_NATIVE_DESKTOP_POINTER_VIEWPORT=(2304)x(768|800)$",
                         lines, re.M)
    if len(reports) != 1:
        raise RuntimeError("missing or ambiguous Start tablet viewport")
    width, height = map(int, reports[0])

    def click(x, y):
        if not (0 <= x < width and 0 <= y < height):
            raise RuntimeError("Start input outside confirmed viewport")
        coords = (round(x*32767/(width-1)), round(y*32767/(height-1)))
        qmp_input(args.qmp, *({"type": "abs", "data": {"axis": axis, "value": value}}
                              for axis, value in zip(("x", "y"), coords)))
        for down in (True, False):
            qmp_input(args.qmp, {"type": "btn", "data": {"down": down, "button": "left"}})
        # Keep the real pointer on the button until GTK processes release.
        # A following absolute event can otherwise reach libinput first.

    return click


def capture_native_start_lock_transition(args, baseline, deadline, *, opened):
    """Require the Start delta at the primary and no change on the secondary."""
    stage = "opened" if opened else "closed-after-unlock"
    limit = min(deadline, time.monotonic() + 10)
    while time.monotonic() < limit:
        primary = dump(args.qmp, args.report / f"native-start-lock-{stage}-0.ppm", 0)
        if start_visual_delta(baseline[0], primary, opened=opened) is not None:
            break
        time.sleep(0.08)
    else:
        raise RuntimeError(f"no expected Start lock frame for stage {stage}")
    secondary = dump(args.qmp, args.report / f"native-start-lock-{stage}-1.ppm", 1)
    if secondary != baseline[1]:
        raise RuntimeError(f"Start lock transition changed secondary output during {stage}")
    return [primary, secondary]


def prove_native_start_pointer(args, before, deadline):
    click = native_start_clicker(args)
    click(1640, 650)
    time.sleep(0.35)
    wrong = [dump(args.qmp, args.report / f"native-start-away-{head}.ppm", head)
             for head in range(2)]
    if wrong != before:
        raise RuntimeError("other monitor's click changed the installed desktop")

    for stage, opened in (("opened", True), ("closed", False), ("reopened", True), ("retired", False)):
        click(30, 755)
        limit = min(deadline, time.monotonic() + 10)
        while time.monotonic() < limit:
            primary = dump(args.qmp, args.report / f"native-start-{stage}-0.ppm", 0)
            delta = start_visual_delta(before[0], primary, opened=opened)
            if delta is not None:
                break
            time.sleep(0.08)
        else:
            raise RuntimeError(f"no expected visible Start frame for stage {stage}")
        secondary = dump(args.qmp, args.report / f"native-start-{stage}-1.ppm", 1)
        if secondary != before[1]:
            raise RuntimeError(f"Start changed unselected output during {stage}")
        print(f"MELANIA_QEMU_DM_NATIVE_START_HOST_STAGE={stage} menu_pixels={delta[0]} launcher_pixels={delta[1]}", flush=True)
    print("MELANIA_QEMU_DM_NATIVE_START_HOST_POINTER_PASS=true", flush=True)


def prove_native_start_search(args, before, deadline, phase):
    click = native_start_clicker(args)

    def key(qcode):
        for down in (True, False):
            qmp_input(args.qmp, {"type": "key", "data": {"down": down,
                      "key": {"type": "qcode", "data": qcode}}})

    def diff_region(first, second, box):
        x0,y0,x1,y1=box
        return sum(first[1][at:at+3] != second[1][at:at+3]
                   for y in range(y0,y1) for x in range(x0,x1)
                   for at in (3*(1280*y+x),))

    def capture(stage, predicate):
        limit = min(deadline, time.monotonic()+10)
        while time.monotonic() < limit:
            primary = dump(args.qmp,args.report/f"native-search-{stage}-0.ppm",0)
            if predicate(primary):
                break
            time.sleep(.08)
        else:
            raise RuntimeError(f"no expected Start search frame for {stage}")
        second = dump(args.qmp,args.report/f"native-search-{stage}-1.ppm",1)
        if second != before[1]:
            raise RuntimeError(f"Start search changed unselected output in {stage}")
        return primary

    query=(54,329,421,363)
    results=(25,377,510,660)
    click(30, 755)
    opened=capture("opened",lambda p:start_visual_delta(before[0],p,opened=True) is not None)
    phase.sendall(b"F")
    wait_marker(args.serial,"MELANIA_QEMU_DM_NATIVE_START_SEARCH_FOCUSED=true",deadline)
    for name in "file":
        key(name)
    searched=capture("typed",lambda p:start_visual_delta(before[0],p,opened=True) is not None
                     and diff_region(opened,p,query)>=80 and diff_region(opened,p,results)>=1000)
    key("esc")
    capture("escaped",lambda p:start_visual_delta(before[0],p,opened=False) is not None)
    phase.sendall(b"H")
    wait_marker(args.serial,"MELANIA_QEMU_DM_NATIVE_START_SEARCH_HIDDEN=true",deadline)
    key("f")  # Closed, the registered key must not reach the old search field.
    capture("closed-key",lambda p:start_visual_delta(before[0],p,opened=False) is not None)
    click(30, 755)
    capture("reopened",lambda p:start_visual_delta(before[0],p,opened=True) is not None
            and diff_region(opened,p,query)<=120 and diff_region(searched,p,results)>=1000)
    click(30, 755)
    capture("retired",lambda p:start_visual_delta(before[0],p,opened=False) is not None)
    print("MELANIA_QEMU_DM_NATIVE_START_HOST_SEARCH_PASS=true",flush=True)


def prove_native_start_settings(args, before, deadline, phase):
    native_start_clicker(args)(30, 755)
    limit = min(deadline, time.monotonic() + 10)
    while time.monotonic() < limit:
        opened = dump(args.qmp, args.report / "native-start-settings-opened-0.ppm", 0)
        if start_visual_delta(before[0], opened, opened=True) is not None:
            break
        time.sleep(0.08)
    else:
        raise RuntimeError("Start did not open for the installed Settings launch")
    if dump(args.qmp, args.report / "native-start-settings-opened-1.ppm", 1) != before[1]:
        raise RuntimeError("Opening Start changed the secondary output")
    phase.sendall(b"F")
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_START_SEARCH_FOCUSED=true", deadline)
    for count, code in enumerate("impostazioni", 1):
        press_key(args.qmp, code, edge_delay=0.025)
        phase.sendall(b"K")
        wait_marker(args.serial, f"MELANIA_QEMU_DM_NATIVE_START_SETTINGS_LETTER={count:02d}", deadline)
    phase.sendall(b"H")
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_START_SETTINGS_QUERY_READY=true", deadline)
    press_key(args.qmp, "ret", edge_delay=0.025)
    phase.sendall(b"V")
    wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_START_SETTINGS_VISIBLE=true", deadline)
    first = dump(args.qmp, args.report / "native-start-settings-app-0.ppm", 0)
    second = dump(args.qmp, args.report / "native-start-settings-app-1.ppm", 1)
    if second != before[1] or first[0] != before[0][0]:
        raise RuntimeError("Settings launch changed the unselected output or desktop extent")
    width, height = first[0]
    # The upper desktop is outside the Start menu and does not include the
    # taskbar. Visibility requires actual new application pixels there.
    start = 3*width*80
    end = 3*width*270
    changed = sum(first[1][at:at+3] != before[0][1][at:at+3] for at in range(start, end, 3))
    if changed < 2000 or first == opened:
        raise RuntimeError("No visible Settings window after its KMS acknowledgement")
    print("MELANIA_QEMU_DM_NATIVE_START_SETTINGS_HOST_PASS=true", flush=True)


def ordinary_app_point(heads):
    # The retained ordinary SHM app fixture paints the sixth frame in a
    # unique color. Require an interior patch before directing a real click.
    widths = [item[0][0] for item in heads]
    height = max(item[0][1] for item in heads)
    color = bytes((132, 226, 73))
    candidates = []
    left = 0
    for (width, local_height), pixels in heads:
        seen = [(i % width, i // width) for i in range(width * local_height)
                if pixels[3*i:3*i+3] == color]
        if len(seen) > 1024:
            x = (min(a for a, _ in seen) + max(a for a, _ in seen)) // 2
            y = (min(b for _, b in seen) + max(b for _, b in seen)) // 2
            if (5 <= x < width - 5 and 5 <= y < local_height - 5 and
                    all(pixels[3*(row*width+col):3*(row*width+col)+3] == color
                        for row in range(y-5, y+6) for col in range(x-5, x+6))):
                candidates.append(((left+x)*32767//(sum(widths)-1), y*32767//(height-1)))
        left += width
    if len(candidates) != 1:
        raise RuntimeError("no unambiguous original ordinary app in frame six")
    return candidates[0]


def run_ordinary_packaged_lock(args):
    from qemu_live_lock_graphical_credential import (
        private_parent, read_installed_guest_credential, wrong_for,
    )
    private_parent(args.phase.parent)
    private_parent(args.qmp.parent)
    deadline = time.monotonic() + args.timeout
    original_count = args.ordinary_output_count
    console_modes = [(1280, 800)] if original_count == 1 else [(1280, 800), (1024, 768)]
    expected_modes = ([(800,600),(800,600)] if args.ordinary_kept_raw_both else
                      [(1280,800),(800,600)] if args.ordinary_kept_raw else console_modes)

    def wait(step):
        wait_marker(args.serial, f"MELANIA_QEMU_ORDINARY_LOCK_{step}=true", deadline)

    def capture(label, allow_console_seed=False):
        images = [dump(args.qmp, args.report / f"ordinary-{label}-{head}.ppm", head)
                  for head in range(original_count)]
        actual_modes = [image[0] for image in images]
        if actual_modes != expected_modes and not (
                allow_console_seed and args.ordinary_kept_raw and
                all(actual in (old,kept) for actual,old,kept in zip(actual_modes,console_modes,expected_modes))):
            raise RuntimeError("ordinary lock changed the original verified monitor modes")
        return images

    with socket.socket(socket.AF_UNIX) as phase:
        phase.settimeout(25)
        connect_phase(phase, args.phase, deadline)
        wait("APP_READY")
        if original_count == 1:
            # The root observer has to independently verify the live DRM
            # connector count and immutable one-output profile. A missing
            # second screenshot is not evidence that the scene has one head.
            wait_marker(args.serial, "MELANIA_QEMU_ORDINARY_LOCK_ORIGINAL_OUTPUT_COUNT=1", deadline)
        before = capture("before")
        point = ordinary_app_point(before)
        # Separate USB tablet reports from button and keyboard edges under TCG.
        qmp_input(args.qmp, *({"type": "abs", "data": {"axis": axis, "value": value}}
                              for axis, value in zip(("x", "y"), point)))
        time.sleep(0.35)
        for down in (True, False):
            qmp_input(args.qmp, {"type": "btn", "data": {"down": down, "button": "left"}})
            time.sleep(0.35)
        print("MELANIA_QEMU_ORDINARY_LOCK_HOST_CLICK_SENT=true", flush=True)
        press_key(args.qmp, "f7", edge_delay=0.25)
        print("MELANIA_QEMU_ORDINARY_LOCK_HOST_F7_SENT=true", flush=True)
        wait("APP_FOCUSED")
        initial_prompt = None
        if args.ordinary_s3_awake:
            wait("S3_AWAKE_READY")
            still_open = capture("awake-before-suspend")
            if ordinary_app_point(still_open) != point or still_open[1:] != before[1:]:
                raise RuntimeError("awake suspend did not begin with the original desktop")
        else:
            # A settled raw-mode change makes the TCG display/input loop
            # briefly slower than the unchanged-mode fixture. Let F7's
            # release and each physical chord edge reach a separate poll.
            # The entire chord still remains below the recognizer's 2s limit.
            if args.ordinary_kept_raw:
                time.sleep(0.45)
            edge_gap = 0.25 if args.ordinary_kept_raw else 0.08
            for key, down in (("meta_l", True), ("l", True), ("l", False), ("meta_l", False)):
                key_edge(args.qmp, key, down)
                time.sleep(edge_gap)
            if args.ordinary_kept_raw:
                print("MELANIA_QEMU_ORDINARY_LOCK_HOST_RAW_LOCK_CHORD_SENT=true", flush=True)
            wait("PROMPT_READY")
            primary, *secondary = capture("prompt")
            initial_prompt = primary
            verify_graphical_primary(*primary, expected_size=expected_modes[0])
            if any(any(pixels) for _, pixels in secondary):
                raise RuntimeError("ordinary lock exposed secondary monitor pixels")
        if args.ordinary_s3:
            # Fetch over the private phase socket before S3; retain it
            # only in this observer, and send keyboard input after Ready.
            private_parent(args.wake_credential_socket.parent)
            with socket.socket(socket.AF_UNIX) as credential_channel:
                credential_channel.settimeout(25)
                connect_phase(credential_channel, args.wake_credential_socket, deadline)
                credential_channel.sendall(b"C")
                wake_secret = read_installed_guest_credential(credential_channel)
            phase.sendall(b"S")
            wait("S3_ENTER")
            sleep_deadline = min(deadline, time.monotonic() + 60)
            while qmp_command(args.qmp, "query-status", {}).get("status") != "suspended":
                if time.monotonic() >= sleep_deadline:
                    raise RuntimeError("installed native guest did not reach ACPI S3")
                time.sleep(0.25)
            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_SUSPENDED=true", flush=True)
            qmp_command(args.qmp, "system_wakeup", {})
            if args.ordinary_s3_awake:
                wait("S3_AWAKE_PROTECTED_RETIREMENT")
            wait("S3_RETURNED")
            # A virtio output can briefly have no scanout when the kernel
            # returns from deep sleep. Only the exact QEMU inactive images
            # observed in this disposable fixture (or all-black) may wait.
            # Unexpected pixels fail immediately; success still requires the
            # genuine graphical prompt and an opaque secondary.
            inactive = (
                "70e2dba75da7a91682038f88ab1c50441de7601f77671174da2837254324d13b",
                "1e91740fecb0a38bd757e9645d566ff3b26f6292c6f426724c86bda63d9add85",
            )
            resume_deadline = min(deadline, time.monotonic() + 15)
            black_pair_seen = False
            try:
                while True:
                    primary, *secondary = capture("woke-protected", allow_console_seed=True)
                    if args.ordinary_kept_raw and [image[0] for image in [primary, *secondary]] != expected_modes:
                        # During explicit raw restoration a freshly acquired
                        # console may briefly have its original raw modes.
                        # Wait only for all-black or already known inactive
                        # transport placeholders: no client or prompt pixels
                        # and no credential entry on the predecessor geometry.
                        if not all(not any(pixels) or hashlib.sha256(pixels).hexdigest() == inactive[i]
                                   for i, (_, pixels) in enumerate([primary, *secondary])):
                            raise RuntimeError("kept raw wake exposed pixels before restored mode")
                        if time.monotonic() >= resume_deadline:
                            raise RuntimeError("kept raw wake never restored confirmed timing")
                        time.sleep(0.35)
                        continue
                    secondary_inactive = any(hashlib.sha256(pixels).hexdigest() == inactive[1]
                                             for _, pixels in secondary)
                    # Independent partial evidence only: both screenshot
                    # pixel arrays are black, not QEMU's inactive placeholder.
                    # Never send credentials on the strength of black alone.
                    secondary_black = not any(any(pixels) for _, pixels in secondary)
                    if not black_pair_seen and not any(primary[1]) and secondary_black:
                        black_pair_seen = True
                        # Never label one real screenshot a verified pair.
                        black_marker = "BLACK_SINGLE" if original_count == 1 else "BLACK_PAIR"
                        print(f"MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_{black_marker}=true", flush=True)
                    if not secondary_black and not secondary_inactive:
                        raise RuntimeError("installed S3 wake exposed secondary monitor pixels")
                    primary_pending = (not any(primary[1]) or
                                       hashlib.sha256(primary[1]).hexdigest() == inactive[0])
                    if not primary_pending:
                        verify_graphical_primary(*primary, expected_size=expected_modes[0])
                        if not secondary_inactive:
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_PROTECTED_NOTICE=true", flush=True)
                            wait("S3_INPUT_FENCED")
                            primary, *secondary = capture("woke-locked")
                            verify_graphical_primary(*primary, expected_size=expected_modes[0])
                            if primary == initial_prompt or any(any(pixels) for _, pixels in secondary):
                                raise RuntimeError("installed wake did not keep its distinct protected prompt")
                            if args.ordinary_kept_raw:
                                print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_KEPT_RAW_PIXELS=true", flush=True)
                                if args.ordinary_kept_raw_both:
                                    print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_KEPT_RAW_BOTH_PIXELS=true", flush=True)
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_LOCKED_FRAME=true", flush=True)
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_INPUT_FENCED=true", flush=True)
                            time.sleep(10)
                            idle_primary, *idle_secondary = capture("woke-protected-idle")
                            if idle_primary != primary or idle_secondary != secondary:
                                raise RuntimeError("installed wake lost protected scanouts while idle")
                            press_key(args.qmp, "f8", edge_delay=0.25)
                            wait("S3_PROTECTED_KEY")
                            wait("S3_AUTH_READY")
                            ready, *secondary = capture("woke-auth-ready")
                            verify_graphical_primary(*ready, expected_size=expected_modes[0])
                            if any(any(pixels) for _, pixels in secondary):
                                raise RuntimeError("installed wake Ready exposed secondary pixels")
                            # Actual fixture account passwords are 24 hex digits.
                            # No real credential is fetched or passed on this path.
                            type_credential(args.qmp, b"wrong")
                            wait("S3_AUTH_DENIED")
                            denied, *secondary = capture("woke-auth-denied")
                            verify_graphical_primary(*denied, rejected=True, expected_size=expected_modes[0])
                            if any(any(pixels) for _, pixels in secondary) or denied == ready:
                                raise RuntimeError("installed wake denial did not preserve protected outputs")
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_PAM_DENIAL_PROTECTED=true", flush=True)
                            press_key(args.qmp, "ret", edge_delay=0.25)
                            wait("S3_AUTH_RETRY_READY")
                            retry, *secondary = capture("woke-auth-retry")
                            verify_graphical_primary(*retry, expected_size=expected_modes[0])
                            if any(any(pixels) for _, pixels in secondary):
                                raise RuntimeError("installed wake retry exposed secondary pixels")
                            try:
                                # The wake loop checks retained identities between
                                # dispatches. Allow multiple USB polls between
                                # edges of the longer valid credential under TCG.
                                type_credential(args.qmp, wake_secret, edge_delay=0.115)
                            finally:
                                del wake_secret
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_VALID_INPUT_SENT=true",
                                  flush=True)
                            wait("S3_NORMAL_READY")
                            restored = capture("woke-normal-session")
                            if ordinary_app_point(restored) != point or restored[1:] != before[1:]:
                                raise RuntimeError("installed wake did not replay the original verified scene")
                            phase.sendall(b"R")
                            press_key(args.qmp, "f9", edge_delay=0.25)
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_RESTORE_F9_SENT=true", flush=True)
                            wait("S3_ORIGINAL_KEY_READY")
                            # Restore keyboard focus before clicking, rather
                            # than using a click to mask a missing restoration.
                            for destination in ((0, 0), point):
                                qmp_input(args.qmp, *({"type": "abs", "data": {"axis": axis, "value": value}}
                                                    for axis, value in zip(("x", "y"), destination)))
                                time.sleep(0.35)
                            for down in (True, False):
                                qmp_input(args.qmp, {"type": "btn", "data": {"down": down, "button": "left"}})
                                time.sleep(0.35)
                            wait("S3_ORIGINAL_POINTER_READY")
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_POINTER_PASS=true", flush=True)
                            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_PIXELS_AND_KEYS_PASS=true", flush=True)
                            return
                    if time.monotonic() >= resume_deadline:
                        raise RuntimeError("no protected scanout returned after installed S3 wake")
                    time.sleep(0.35)
            except Exception as error:
                # Publish the reason before the guest can shut down and
                # terminate the observer in response to our abort.
                print(f"MELANIA_QEMU_ORDINARY_LOCK_HOST_S3_ABORT={error}", flush=True)
                # The guest is waiting for C, which must not be sent on a
                # protection failure. An explicit abort lets it clean up.
                try:
                    phase.sendall(b"X")
                except OSError:
                    pass
                raise
        print("MELANIA_QEMU_ORDINARY_LOCK_HOST_PROMPT_PIXELS_VERIFIED=true", flush=True)
        phase.sendall(b"C")
        secret = read_installed_guest_credential(phase)
        try:
            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_CREDENTIAL_CHANNEL_READY=true", flush=True)
            # QMP replies acknowledge enqueue, not USB polling. Under
            # TCG allow each complete HID edge before the next character.
            virtio = "MELANIA_QEMU_ORDINARY_LOCK_ROOT_VIRTIO_KEYBOARD=true" in args.serial.read_text(errors="replace").splitlines()
            if virtio:
                # The guest verifies a live complete neutral release in its
                # actual protected editor. Explicit edge delivery does not
                # depend on a QEMU virtual-time scheduled release timer.
                press_key(args.qmp, "f8", edge_delay=0.25)
                wait("NEUTRAL_FIRST_READY")
                print("MELANIA_QEMU_ORDINARY_LOCK_HOST_NEUTRAL_FIRST_VERIFIED=true", flush=True)
                # Synthetic fixture accounts are 24 hex digits; this
                # distinct short incorrect string is never a real secret.
                type_credential(args.qmp, b"wrong", edge_delay=0.20)
            else:
                timed_ordinary_credential(args.qmp, wrong_for(secret))
            phase.sendall(b"W")
            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_WRONG_INPUT_DELIVERED=true", flush=True)
            wait("REJECTED_READY")
            primary, *secondary = capture("rejected")
            verify_graphical_primary(*primary, rejected=True, expected_size=expected_modes[0])
            if any(any(pixels) for _, pixels in secondary):
                raise RuntimeError("ordinary rejection exposed secondary monitor pixels")
            # Retry binds a fresh editor. Let the neutral key and its
            # release settle fully before beginning the next entry.
            if virtio:
                press_key(args.qmp, "f8", edge_delay=0.25)
                wait("NEUTRAL_RETRY_READY")
                print("MELANIA_QEMU_ORDINARY_LOCK_HOST_NEUTRAL_RETRY_VERIFIED=true", flush=True)
                type_credential(args.qmp, secret, edge_delay=0.20)
            else:
                timed_ordinary_key(args.qmp, "f8")
                time.sleep(0.35)
                timed_ordinary_credential(args.qmp, secret)
            phase.sendall(b"R")
            print("MELANIA_QEMU_ORDINARY_LOCK_HOST_CORRECT_INPUT_DELIVERED=true", flush=True)
        finally:
            del secret
        wait("RESTORED_READY")
        restored = capture("restored")
        if ordinary_app_point(restored) != point or restored[1:] != before[1:]:
            raise RuntimeError("original ordinary app or secondary desktop did not return")
        press_key(args.qmp, "f9", edge_delay=0.08)
    print("MELANIA_QEMU_ORDINARY_LOCK_HOST_PIXELS_AND_KEYS_PASS=true", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("serial", "qmp", "phase", "report"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--timeout", type=int, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--ordinary-packaged", action="store_true")
    mode.add_argument("--authenticate", action="store_true")
    mode.add_argument("--graphical", action="store_true")
    mode.add_argument("--graphical-auth", type=Path)
    mode.add_argument("--installed-graphical-auth", action="store_true",
                      help="Use the disposable installed guest's private phase socket")
    parser.add_argument("--installed-retained-panel", action="store_true",
                        help="Require a real GTK panel in the installed PAM lock baseline")
    parser.add_argument("--installed-shell-startup", action="store_true",
                        help="Check authenticated native first panel frame with no XDG apps")
    parser.add_argument("--installed-empty-shell-lock", action="store_true",
                        help="Verify actual installed PAM lock and restore without XDG app fixtures")
    parser.add_argument("--installed-desktop-startup", action="store_true",
                        help="Check authenticated native desktop wallpaper and child retirement")
    parser.add_argument("--installed-desktop-lock", action="store_true",
                        help="Verify actual installed PAM lock and restore with the native wallpaper")
    parser.add_argument("--installed-start-lock", action="store_true",
                        help="Verify actual installed PAM lock and restore with Start open")
    parser.add_argument("--installed-desktop-pointer", action="store_true",
                        help="Verify actual desktop context menu with registered USB tablet input")
    parser.add_argument("--installed-start-pointer", action="store_true",
                        help="Verify actual Start open/close/reopen through the installed taskbar")
    parser.add_argument("--installed-start-search", action="store_true",
                        help="Verify actual Start keyboard search and Escape retirement")
    parser.add_argument("--installed-start-settings", action="store_true",
                        help="Verify actual installed Settings launched by Start search")
    parser.add_argument("--ordinary-kept-raw", action="store_true",
                        help="Require actual kept secondary 800x600 timing before and after protected S3")
    parser.add_argument("--ordinary-kept-raw-both", action="store_true",
                        help="Require real kept 800x600 timing on both original monitors")
    parser.add_argument("--ordinary-output-count", type=int, choices=(1, 2), default=2,
                        help="Expected independently verified ordinary lock output cohort")
    parser.add_argument("--ordinary-s3", action="store_true")
    parser.add_argument("--ordinary-s3-awake", action="store_true")
    parser.add_argument("--wake-credential-socket", type=Path)
    args = parser.parse_args()
    if args.ordinary_s3 != (args.wake_credential_socket is not None):
        parser.error("--wake-credential-socket is required only with --ordinary-s3")
    if args.ordinary_s3_awake and not args.ordinary_s3:
        parser.error("--ordinary-s3-awake requires --ordinary-s3")
    if args.ordinary_s3 and not args.ordinary_packaged:
        parser.error("--ordinary-s3 requires --ordinary-packaged")
    if args.ordinary_output_count == 1 and (not args.ordinary_packaged or args.ordinary_s3_awake):
        parser.error("single-output witness requires the exact ordinary protected fixture")
    if args.ordinary_kept_raw_both and not args.ordinary_kept_raw:
        parser.error("two kept raw timings require ordinary-kept-raw scope")
    if args.ordinary_kept_raw and (not args.ordinary_packaged or not args.ordinary_s3 or
            args.ordinary_s3_awake or args.ordinary_output_count != 2):
        parser.error("kept raw wake witness requires the exact dual protected S3 fixture")
    if args.ordinary_packaged:
        run_ordinary_packaged_lock(args)
        return
    extra_modes = sum((args.installed_retained_panel, args.installed_shell_startup,
                       args.installed_empty_shell_lock, args.installed_desktop_startup,
                       args.installed_desktop_lock, args.installed_desktop_pointer,
                       args.installed_start_pointer, args.installed_start_search, args.installed_start_lock,
                       args.installed_start_settings))
    if extra_modes and not args.installed_graphical_auth:
        parser.error("installed panel probes require --installed-graphical-auth transport")
    if extra_modes > 1:
        parser.error("installed panel probes must select exactly one mode")
    if args.installed_start_lock:
        args.installed_desktop_lock = True
    if args.installed_desktop_lock:
        # Same actual keyboard/PAM protocol; only the initial cohort differs.
        args.installed_empty_shell_lock = True
    graphical_auth = args.graphical_auth is not None or args.installed_graphical_auth
    auth = args.authenticate or graphical_auth
    graphical = args.graphical or graphical_auth
    if args.installed_graphical_auth:
        from qemu_live_lock_graphical_credential import private_parent
        private_parent(args.phase.parent)
        private_parent(args.qmp.parent)
    deadline = time.monotonic() + args.timeout
    with socket.socket(socket.AF_UNIX) as phase:
        phase.settimeout(8)
        # Establish the host end while the VM boots. Do not mix late
        # virtio-serial port negotiation with the first B/L phase byte.
        connect_phase(phase, args.phase, deadline)
        if (args.installed_desktop_startup or args.installed_desktop_pointer or
                args.installed_start_pointer or args.installed_start_search or args.installed_start_settings):
            desktop = capture_native_desktop_startup(args, deadline)
            if args.installed_desktop_pointer:
                verify_native_desktop_context(args, desktop, deadline)
            elif args.installed_start_pointer:
                prove_native_start_pointer(args, desktop, deadline)
            elif args.installed_start_search:
                prove_native_start_search(args, desktop, deadline, phase)
            elif args.installed_start_settings:
                prove_native_start_settings(args, desktop, deadline, phase)
            phase.sendall(b"Q")
            wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_SESSION_PASS=true", deadline)
            print("MELANIA_QEMU_DM_NATIVE_SHELL_HOST_CLEANUP_PASS=true", flush=True)
            return
        if args.installed_shell_startup or args.installed_empty_shell_lock:
            before = (capture_native_desktop_startup(args, deadline) if args.installed_desktop_lock
                      else capture_native_shell_startup(args, deadline))
            if args.installed_shell_startup:
                phase.sendall(b"Q")
                wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_SHELL_STARTUP_SESSION_PASS=true", deadline)
                print("MELANIA_QEMU_DM_NATIVE_SHELL_HOST_CLEANUP_PASS=true", flush=True)
                return
        if args.installed_start_lock:
            start_lock_baseline = before
            start_lock_click = native_start_clicker(args)
            start_lock_click(30, 755)
            before = capture_native_start_lock_transition(args, start_lock_baseline, deadline, opened=True)
            phase.sendall(b"O")
            wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_START_LOCK_OPEN_CONFIRMED=true", deadline)
        panel_baseline = None
        if args.installed_retained_panel:
            # Snapshot both original windows before releasing the guest to
            # start the real GTK client. Keep these separate from "before
            # lock", which must include the on-screen panel.
            wait_marker(args.serial, "MELANIA_QEMU_DM_RETAINED_PANEL_BASE_READY=true", deadline)
            panel_baseline = [dump(args.qmp, args.report / f"installed-panel-base-{head}.ppm", head)
                              for head in range(2)]
            phase.sendall(b"P")
        if not args.installed_empty_shell_lock:
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_DESKTOP_READY=true", deadline)
            before = [dump(args.qmp, args.report / f"live-lock-before-{head}.ppm", head)
                      for head in range(2)]
        if panel_baseline is not None:
            heights = re.findall(r"^MELANIA_QEMU_DM_RETAINED_PANEL_HEIGHT=([0-9]{2})$",
                                 args.serial.read_text(errors="replace").replace("\r", ""), re.M)
            if len(heights) != 1:
                raise RuntimeError("missing or ambiguous installed panel presentation receipt")
            verify_retained_panel_baseline(panel_baseline, before, int(heights[0]))
            print("MELANIA_QEMU_DM_RETAINED_PANEL_HOST_BASELINE_PASS=true", flush=True)
        if not all(any(pixels) for _, pixels in before) or before[0] == before[1]:
            raise RuntimeError("desktop did not have two distinct, visible heads")
        point = None
        if auth and not args.installed_empty_shell_lock:
            point = original_b_tablet_point(before)
            phase.sendall(b"B")
            print(f"MELANIA_QEMU_LIVE_LOCK_HOST_BASELINE_TARGET={point}", flush=True)
            select_original_b(args.qmp, point)
            # Different guest devices can dispatch in either order. Wait
            # for the compositor's physical click receipt, not the QMP ACK.
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_BASELINE_CLICK_FOCUSED=true", deadline)
            press_key(args.qmp, "f7")
            print("MELANIA_QEMU_LIVE_LOCK_HOST_BASELINE_QMP_ACK=true", flush=True)
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_BASELINE_KEYS_READY=true", deadline)
        phase.sendall(b"L")
        if args.installed_graphical_auth:
            for name, down, edge in (("meta_l", True, "META_DOWN"), ("l", True, "LETTER_DOWN"),
                                     ("l", False, "LETTER_UP"), ("meta_l", False, "META_UP")):
                key_edge(args.qmp, name, down)
                print(f"MELANIA_QEMU_LIVE_LOCK_HOST_SHORTCUT_EDGE_{edge}=true", flush=True)
                wait_marker(args.serial, f"MELANIA_QEMU_LIVE_LOCK_SHORTCUT_EDGE_{edge}=true", deadline)
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_LOCAL_SHORTCUT_OBSERVED=true", deadline)
            print("MELANIA_QEMU_LIVE_LOCK_HOST_SHORTCUT_QMP_ACK=true", flush=True)
        label = "GRAPHICAL" if graphical else "OPAQUE"
        wait_marker(args.serial, f"MELANIA_QEMU_LIVE_LOCK_{label}_READY=true", deadline)
        for sample in range(2):
            for head in range(2):
                size, pixels = dump(args.qmp, args.report / f"live-lock-{label.lower()}-{sample}-{head}.ppm", head)
                if size != before[head][0]:
                    raise RuntimeError(f"locked head {head} changed size")
                if graphical and head == 0:
                    verify_graphical_primary(size, pixels)
                elif any(pixels):
                    raise RuntimeError(f"locked head {head} is not fully black")
        if auth:
            if graphical_auth:
                from qemu_live_lock_graphical_credential import (
                    read_installed_guest_credential, take_host_credential, wrong_for,
                )
                if args.installed_graphical_auth:
                    phase.sendall(b"C")
                    secret = read_installed_guest_credential(phase)
                else:
                    secret = take_host_credential(args.graphical_auth)
                type_credential(args.qmp, wrong_for(secret))
                print("MELANIA_QEMU_LIVE_LOCK_WRONG_INPUT_DELIVERED_TO_QMP=true", flush=True)
            else:
                phase.sendall(b"D")
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_DENIED_READY=true", deadline)
            for head in range(2):
                size, pixels = dump(args.qmp, args.report / f"live-lock-denied-{head}.ppm", head)
                if size != before[head][0]:
                    raise RuntimeError("rejected credential changed display extent")
                if graphical and head == 0:
                    verify_graphical_primary(size, pixels, rejected=True)
                elif any(pixels):
                    raise RuntimeError(f"rejected credential exposed head {head}")
            if point is not None:
                select_original_b(args.qmp, point)
            if graphical_auth:
                type_credential(args.qmp, secret)
                del secret
                print("MELANIA_QEMU_LIVE_LOCK_CORRECT_INPUT_DELIVERED_TO_QMP=true", flush=True)
            else:
                press_key(args.qmp, "f8")
                wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_KEY_PAIR_ISOLATED_READY=true", deadline)
                phase.sendall(b"A")
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_RESTORED_READY=true", deadline)
            for head in range(2):
                restored = dump(args.qmp, args.report / f"live-lock-restored-{head}.ppm", head)
                if restored != before[head]:
                    raise RuntimeError(f"head {head} did not restore its original desktop pixels")
            if args.installed_start_lock:
                start_lock_click(30, 755)
                capture_native_start_lock_transition(args, start_lock_baseline, deadline, opened=False)
                phase.sendall(b"R")
                wait_marker(args.serial, "MELANIA_QEMU_DM_NATIVE_START_LOCK_RETIRED=true", deadline)
                print("MELANIA_QEMU_DM_NATIVE_START_LOCK_HOST_PIXELS_PASS=true", flush=True)
            if panel_baseline is not None:
                print("MELANIA_QEMU_DM_RETAINED_PANEL_HOST_RESTORED_PASS=true", flush=True)
            if point is not None:
                phase.sendall(b"K")
                select_original_b(args.qmp, point)
                # The physical click receipt is not the QMP ACK.
                wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_RESTORED_CLICK_FOCUSED=true", deadline)
                press_key(args.qmp, "f9")
                wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_RESTORED_KEYS_READY=true", deadline)
            else:
                print("MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_HOST_RESTORED_PASS=true", flush=True)
        if args.graphical:
            # Empty Enter cannot submit. A real USB
            # character and Enter must reach only the protected editor.
            press_key(args.qmp, "ret")
            press_key(args.qmp, "a")
            press_key(args.qmp, "ret")
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_GRAPHICAL_KEY_DISCARDED=true", deadline)
            primary = dump(args.qmp, args.report / "live-lock-typed-0.ppm", 0)
            secondary = dump(args.qmp, args.report / "live-lock-typed-1.ppm", 1)
            verify_graphical_primary(*primary)
            if secondary[0] != before[1][0] or any(secondary[1]):
                raise RuntimeError("typing exposed the protected secondary output")
            print("MELANIA_QEMU_LIVE_LOCK_HOST_GRAPHICAL_KEY_DISCARDED=true", flush=True)
        phase.sendall(b"Q")
    if not args.installed_graphical_auth:
        wait_marker(args.serial, "MELANIA_QEMU_FOCUSED_LIVE_LOCK_HOLD_PASS=true", deadline)
    if args.authenticate:
        wait_marker(args.serial, "MELANIA_QEMU_FOCUSED_LIVE_LOCK_AUTH_PASS=true", deadline)
        print("MELANIA_QEMU_LIVE_LOCK_HOST_AUTH_CAPTURES_PASS=true")
        print("MELANIA_QEMU_LIVE_LOCK_HOST_REAL_KEYS_PASS=true")
    if graphical_auth:
        marker = ("MELANIA_QEMU_DM_NATIVE_EMPTY_SHELL_LOCK_SESSION_PASS=true"
                  if args.installed_empty_shell_lock else
                  "MELANIA_QEMU_DM_GRAPHICAL_LOCK_SESSION_PASS=true"
                  if args.installed_graphical_auth else
                  "MELANIA_QEMU_FOCUSED_LIVE_LOCK_GRAPHICAL_AUTH_PASS=true")
        wait_marker(args.serial, marker, deadline)
        print("MELANIA_QEMU_LIVE_LOCK_HOST_GRAPHICAL_PAM_CAPTURES_PASS=true")
        if not args.installed_empty_shell_lock:
            print("MELANIA_QEMU_LIVE_LOCK_HOST_REAL_KEYS_PASS=true")
    if args.graphical:
        wait_marker(args.serial, "MELANIA_QEMU_FOCUSED_LIVE_LOCK_GRAPHICAL_PASS=true", deadline)
        print("MELANIA_QEMU_LIVE_LOCK_HOST_GRAPHICAL_CAPTURES_PASS=true")
    print("MELANIA_QEMU_LIVE_LOCK_HOST_CAPTURES_PASS=true")


if __name__ == "__main__":
    main()
