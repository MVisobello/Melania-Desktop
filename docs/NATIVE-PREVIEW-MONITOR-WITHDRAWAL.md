# Monitor withdrawal during a native display preview

This is an experimental, opt-in QEMU diagnostic, not support for a production
display-manager session. Labwc is unchanged. The two-head virtio fixture starts
with two original Wayland toplevels. It withdraws the second connector during a
real display preview and rejects a Keep request for the obsolete topology.
The normal 50-second confirmation period for stable topologies is unchanged.

The compositor verifies and restores the surviving connector's earlier mode,
repaints both retained roles there, and releases candidate buffers only after
KMS no longer references them. A typed withdrawal receipt is checked again
through the original live DRM descriptor before publishing the single-output
Wayland layout. Old presentation tickets cannot authorize the new layout.
The retained repaint is not a new client acknowledgement: each original role
must commit another buffer and receive its callback only after real scanout.
The guest also checks normal compositor shutdown and the original console.

The `preview-hot-unplug` CI case asserts the safe failure path without opt-in
continuation. The separate `preview-survivor` case asserts live continuation.
The latter requires the verified, isolated two-head fixture, normal orientation,
an unscaled surviving origin, and two quiescent original roles. An arbitrary
physical hotplug, a seat change, rotated or mixed-scale withdrawal, reconnect,
and real-driver recovery are not certified by these tests.
