# Prepared VT switch, retained Wayland SHM trial

The one-output, CPU/SHM QEMU bridge can explicitly prepare one handoff.
On VT1 it requires an idle real client with a verified framebuffer and
no waiting presentation. Preparation suspends input, clears focus and
selections, invalidates the old presentation epoch, stops the renderer,
verifies rollback and releases the DRM descriptor through libseat.

The isolated test switches the kernel to VT2 and back. Only an ordered real
libseat pause/activate allows reacquisition. The new descriptor must have
the same character-node identity, DRM master, and the original connector,
encoder, CRTC, full mode and viewport. The compositor must obtain a real
scanout ACK for the retained SHM scene without sending a duplicate
Wayland frame callback. Only then can it re-enable input and dispatch the
same client's next commit. No client reconnect counts for this test.

An unprepared pause, a relevant GPU uevent, missing output, timeout or
failed rollback still closes the trial. This is not arbitrary VT/GPU
recovery, hardware coverage, a multi-monitor session, or a supported login
backend. It does not change the Labwc fallback or native readiness marker.

The separate experimental idle-loss case omits the prepare signal. It
requires the original presenter to report kernel DRM-master loss, not
successful rollback and not an unrelated renderer or I/O error. After
the old descriptor is released, it requires the original framebuffer
as well as the original full route before the new presenter starts.
It is exercised in a dedicated focused VM, separately from prepared
switching. Loss with an in-flight frame and physical/production use are
still outside this contract.
