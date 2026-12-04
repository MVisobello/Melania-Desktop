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

The policy has no display-settings UI or actual modeset hook yet. Passing its
unit tests does not certify resolution changes or rotation on real hardware.
