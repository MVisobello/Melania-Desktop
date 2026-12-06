# Authenticated wake: bounded client redraw stream

The disposable QEMU wake diagnostic asks the already-restored client to
submit eight new SHM frames for the same toplevel. Each completion requires
a real KMS page flip, readback and independent capture of the changing
region. The untouched toplevel must remain unchanged, and the Wayland
frame callback is acknowledged only after the current capture is verified.
The original pre-suspend presentation authority remains revoked.

This verifies a finite single-output stream after virtual suspend. It
does not enable the normal login path or claim physical-device validation.
