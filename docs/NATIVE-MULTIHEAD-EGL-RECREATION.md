# Renderer recreation with two live native Wayland surfaces

This is an isolated QEMU diagnostic, not native session startup or automatic
GPU recovery. With two active 100%/150% heads and an otherwise ordinary SHM
client, the worker deliberately releases the old GLES context at frame 7.
It first drops all cached GL textures. On the same still-held DRM lease it
creates a fresh context and compares both exact DRM fronts before and after.
The compositor then reimports the current scene's two owned CPU snapshots.

Frames 7 and 8 must present real client pixels on distinct CRTCs from the
new context, with each sampled framebuffer tied to its actual page-flip
receipt. The same two Wayland roles must complete the original test stream,
and the guest must restore the console. The ordinary path remains unchanged.
A loss of device, driver reset, physical hotplug, or suspend is not simulated
by intentionally recreating the context.
