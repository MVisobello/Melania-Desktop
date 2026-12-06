# virtio connector-loss observation

The dual-output QEMU guest temporarily forces its inactive `Virtual-2`
connector off while the compositor owns the DRM descriptor. The observer
independently checks the kernel connector handle and disconnect state,
compares the surviving console route and full timings, then closes the
libseat lease without rendering or modesetting on that lease. The guest
forces the connector back on only after the verified close. A new process
then runs the existing dual-output KMS and retained scene proofs.

This is a kernel-observed transition on disposable virtio hardware, not a
physical cable event, active-CRTC hot-removal, or live Wayland hotplug.
The normal renderer's fail-closed event guard and default session are
unchanged.

The separate active case enables Virtual-2 with a framebuffer owned by the
test, then forces it off only after real CRTC/plane/FB readback. The observer
accepts either a fully detached route or the exact old owned assignment,
while the primary path must remain unchanged. The old process performs no
new presentation or modeset after withdrawal. The guest checks detachment
after process exit before reconnecting and starting the fresh KMS test.
This still does not exercise live Wayland hotplug or a physical monitor.

## Scope of combined validation

The placement policy and retained scene checks are separate from connector
reacquisition. The placement check withdraws the right head logically
while both CRTCs still scan out, then verifies the window moved left and the
right framebuffer became black. The active withdrawal check physically
changes the *virtual* connector in the kernel and validates lease cleanup.
It does not demonstrate that a live Wayland client migrated across the
kernel event. Both checks are required in the dual-output guest.
