# Native XWayland: same-client redraw fixture for disposable QEMU

This patch prepares the client and the independent evidence checker. It does
not admit XWayland in the sleep backend, change PAM, or enable native login.
Existing clipboard and geometry test builds do not need new link flags.

## Build the separate test binary

```bash
cc -O2 -Wall -Wextra -Werror -std=c11 -DMELANIA_QEMU_X11_SLEEP_TEST \
  scripts/melania-qemu-clipboard-gtk.c -o target/debug/melania-qemu-x11-sleep-gtk \
  $(pkg-config --cflags --libs gtk4 x11)
```

Use the test binary as the **original** right-slot GTK client only in a
disposable, dedicated, non-mixed-scale QEMU lane:
`GDK_BACKEND=x11 GSK_RENDERER=cairo MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=YES_DISPOSABLE_QEMU`
with the existing XWayland DISPLAY and positional argument `X11`. Do not
enable the geometry F9 fixture. The client waits for a successful, mapped
`XGetWindowAttributes` round-trip on GDK's original X connection and reports
its own PID, kernel starttime, XID and dimensions. After authentication and
verified replay, an actual QEMU input F9 on that same client repeats the
query, requires the original connection and identity, and schedules one
GTK repaint with a distinct color. No replacement client or synthetic X
input is needed.

## Wire-up required in a follow-up

1. Keep the ordinary Wayland peer on the left and the X11 source on the right.
   Snapshot the running XWayland process's **kernel** PID/start time and
   relay `MELANIA_QEMU_X11_SERVER_BEFORE pid=<pid> start=<ticks>`. Independently
   capture both pre-sleep fronts after KMS presentation, save
   `x11-presleep-{0,1}.ppm`, and emit
   `MELANIA_QEMU_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true` only after capture.
2. Run actual S3, black both fresh fronts, exercise denied and valid PAM,
   and replay the unchanged scene. Pin the original X11 WlSurface/XID/XWM
   identity separately from normal graphics and focus authority. Only the
   authenticated fixture may inject real USB click and F9 into the original
   client. Relay its AFTER and fresh kernel XWayland server AFTER receipts
   before accepting the scoped right CRTC redraw. Do not open ordinary
   Wayland/X11 input, clipboard, or the renderer for this test.
3. Save independent QMP P6 captures
   `dual-{protected,scene,redraw}-wake-{0,1}.ppm`, ordered `qmp-wake.log`
   and `serial.normalized.log`. Use the x/y/width/height in the right
   output's physical coordinates from the kernel-confirmed retained layout:

```bash
python3 scripts/verify-qemu-x11-sleep-continuity.py \
  --report reports/qemu-system-sleep --x11-rect X Y WIDTH HEIGHT
```

The checker requires identical old/replayed images, black protected fronts
on both heads, unchanged left pixels and no right-output change outside the
original X11 window. It checks GTK color samples on the changed right front,
same XWayland and GTK process identities, authenticated right-route flip
ordering, and clean scope revocation. Test fixtures can validate the checker
but cannot substitute for real independent captures and live kernel output.
A fresh, scoped XWayland clipboard round-trip is a separate follow-up; this
fixture does not reuse any pre-sleep selection.
