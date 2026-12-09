# Physical scanout compatibility: atomic TEST_ONLY

This is a non-presenting step for the eventual consolidated hardware
test, **not** a ready native session, installation, or independent request
to test a PC now. It does not modify Labwc, install a session entry, or
enable a production/native Wayland endpoint. The original read-only
preflight remains unchanged.

The narrowly gated native diagnostic checks the active controlling VT
and a classified physical platform before opening libseat. It requires a
nonroot user, a private runtime directory, a single DRM card and one or
two independent existing scanouts, with no external desktop or remote
terminal. It revalidates the same seat, DRM node, CRTC timing and live
fronts throughout. Rendered synthetic buffers remain private; the only
request involving the plane is atomic TEST_ONLY. No KMS mode, connector
or framebuffer is actually switched. The original fronts are read back
after removal of the temporary registrations, and libseat is explicitly
released even on failure.

The candidate uses only a format and explicit modifier advertised both
by the active primary plane and EGL for rendering; GBM must return that
same layout, with no silent legacy or implicit-modifier fallback.
A driver exposing no usable explicit pair stops before the atomic test.
The format query uses the existing descriptor directly, not a graphics
device wrapper whose teardown could send a restoring modeset.

The test follows the separation of candidate validation and application
described in the [Mutter KMS architecture notes](https://github.com/GNOME/mutter/blob/main/doc/mutter-kms-abstractions.md).
The negotiation also takes architectural inspiration from [Mutter's
native renderer](https://github.com/GNOME/mutter/blob/main/src/backends/native/meta-renderer-native.c).
It does not copy their implementation. Support for modifiers, GPUs and
output geometries is inferred only from the actual checked device and
never from this program compiling.

Before this can be included in the hardware handoff, the QEMU acceptance
and scoped runtime paths must pass and the build/rollback artifacts must
be verified. This diagnostic is not a substitute for sustained scanout,
session authentication, hotplug, hardware suspend/resume, or resource
measurements on the final candidate.
