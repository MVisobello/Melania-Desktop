# Native output mode preview transaction

The compositor policy in `native_mode_preview` is intended for resolution,
refresh and orientation changes over the complete set of affected CRTCs.

1. Capture the full original timing and plane orientation for each output,
   own the old framebuffer resources, and test the complete candidate
   through atomic TEST_ONLY. Give the preview a new generation bound to
   the current DRM owner and routing revision.
2. Submit the real candidate. The preview starts its 50-second confirmation
   timer only after a verified receipt on each requested output and a
   matching readback of all modes/orientations. Keep a separate eight-second
   watchdog for missing receipts.
3. Keep only the currently previewed generation and only before the
   monotonic deadline. Otherwise request rollback of the exact old settings,
   with its own new generation, TEST_ONLY, real CRTC receipts and readback.
4. A changed DRM lease or routing inventory cancels the transaction. Reprobe
   under the new owner rather than submitting a cached modeset to a reused
   CRTC. A failed rollback is also a reprobe, not a successful restoration.

The Settings page includes the confirmation card only when explicitly passed
the compositor's per-session `MELANIA_DISPLAY_PREVIEW_SOCKET`. It reads the
current transaction from the compositor, never restarts its timer, and does
not apply a display mode directly. The running desktop session does not
publish this endpoint or support initiating an actual modeset yet. Passing its
unit tests does not certify resolution changes or rotation on real hardware.

### Disposable KMS acceptance probe

`--experimental-qemu-mode-preview` is gated to a dedicated disposable QEMU
console and one stable, unrotated output. It pins two GPU-rendered,
mode-sized framebuffers, tests the full atomic request, presents a different
advertised size, and starts the 50-second monotonic window only after the
matching DRM event and full timing/FB/route readback. It then tests and
presents the original mode, requiring a new DRM event and readback, and
restores the original console before releasing the libseat descriptor.
The focused guest measures the actual elapsed time. A second disposable
probe sends Keep from a separate guest process and verifies the selected
scanout remains past its original deadline. A third sends Revert and
requires a new kernel receipt for the original timing before the deadline.
The guest uses a private, same-UID socket with one bounded command per
connection. Two independent STATUS connections must report the same
generation and a decreasing time; commands targeting the wrong generation
are refused. The socket is available only through the dedicated guest
diagnostic, not the running Settings application. These tests do not certify
rotation, multi-monitor operation or physical GPU behavior.
