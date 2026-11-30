# Native secure-lock groundwork: verified blackout

The new opt-in is a real DRM/GBM/EGL probe using the existing disposable
QEMU-only native KMS path. It allocates two scanout-capable GPU buffers,
renders a nonblack fixture into each, then renders opaque black into each.
Before submission the probe checks every RGBA pixel in bounded horizontal
strips, preserving GL pixel-pack state. Readback is diagnostic only and
does not feed display pixels or store screenshots. Each black frame is
submitted through the existing real DRM page-flip and CRTC/connector/
encoder/framebuffer verification path. The pass marker requires both
buffers plus successful restoration of the original CRTC; guest acceptance
additionally requires release of the original libseat FD and identity
verification. The host harness requires the guest pass.

The new per-output BlackoutCoverage ledger rejects duplicate, stale,
missing, conflicting and revoked tickets. The QEMU probe exercises the
ledger on its single real CRTC; unit tests exercise multiple output
identities. Its epoch is probe-local; a production backend must bind it to
actual seat/DRM acquisition epochs and hotplug routes.

This is NOT a lockscreen, does not expose ext-session-lock-v1, does not
authenticate, and never enables native production login. The black frames
are synthetic fixtures, not a live desktop. The test restores the original
console; this is deliberately not a permanent privacy screen.

Next gates:
- integrate real lock-surface roles with verified output coverage and
  black fallback on missing/failed surfaces; confirm locked only after
  every live output is protected;
- isolate keyboard, pointer, touch, shortcuts, clipboard, IPC and capture
  during lock; test with real ordinary and lock clients;
- preserve black output on locker death; test hotplug and VT revocation;
- integrate a mature PAM-authenticating locker and a protocol-authorized
  unlock. No custom password collection or premature success marker.
- separately implement explicit-consent compositor capture/portal
  PipeWire streaming.

Reference: Smithay 0.7 SessionLockHandler and SessionLocker; the protocol
requires the compositor to present protected output before confirmation:
https://docs.rs/smithay/0.7.0/smithay/wayland/session_lock/trait.SessionLockHandler.html
