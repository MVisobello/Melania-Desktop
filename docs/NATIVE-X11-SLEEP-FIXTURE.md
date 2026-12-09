# Native XWayland: protected S3 continuity in QEMU

The dedicated `qemu-native-xwayland-sleep.yml` workflow runs on relevant PRs
and on request. The GTK payload and Xvfb check run on Ubuntu 24.04; the
maintained QEMU/OVMF runner boots disposable Debian Forky with AVX2 disabled.
Both jobs record the exact revision and verify that the uploaded GTK
payload matches it. The diagnostic is independent of the Wayland DMA-BUF
and fresh-import lanes. It does not activate native login or change Labwc,
PAM configuration, clipboard policy, the host desktop, or default sessions.

## What the proof requires

- Keep the original blue Wayland peer on the left and the original red GTK
  X11 window on the right, with independently pinned XWayland/GTK kernel
  PIDs and start times, mapped XID, compositor role and Wayland connection.
- Independently capture both real pre-sleep KMS fronts using QMP. Enter ACPI
  S3, wake onto a new verified DRM lease, and capture both completely black
  fronts before submitting the denied then valid real PAM attempts. Verify
  the two restored fronts byte-for-byte against their own pre-sleep images.
- Use real QEMU USB events to hit-test and pick the original right window.
  Forward only F9 to its pinned X11 keyboard target; do not activate pointer
  dispatch to the XWayland proxy or reuse ordinary Wayland input, graphics
  or clipboard authorities. GTK performs a fresh X request on its existing
  GDK connection before drawing the new green frame.
- Accept one new copied-SHM frame on the exact right role only. Acquire a
  real KMS receipt on the right CRTC and require the complete 280×180 patch
  to change from exact red to exact green, with its surroundings and the
  whole left front unchanged. Send a frame callback only if the proxy
  actually submitted one. Always revoke scoped access and restore the
  original scanout/console; guest exit status and revocation are checked.

Before authentication, the dedicated X11 fixture primes renderer setup on
the owned **inactive** scanout buffers using only synthetic all-black data.
Both active black fronts and their timings are checked before and after the
warmup. No original window data is read, and no new scanout or input is
allowed. This keeps lazy target/shader initialization out of the unchanged
two-second real post-authentication replay admission window; the serial
artifact includes per-stage timings to diagnose missed deadlines.

The artifact includes all eight raw P6 images, guest and QMP logs, checkout
revision, payload and Cargo-lock fingerprints, and scanout checksums. To
review a downloaded exact run locally:

```bash
python3 scripts/verify-qemu-x11-sleep-continuity.py \
  --report reports/x11-sleep-continuity --expected-revision FULL_COMMIT_SHA
```

This checks independent pixel data, receipt ordering, both KMS routes,
guest exit status and the original GTK and XWayland identities. The same
tester also runs as a second pass in CI. Xvfb/unit checks alone cannot
substitute for these real QEMU captures. The initial qualifying probe is
run 48202268328 at `14e8a0498c9d92532df483b15aa8e2516e1e56ae`. Native
session/physical hardware qualification and bidirectional post-wake
clipboard are separate and are not claimed here.
