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
continuation. The separate `preview-survivor` case asserts live continuation
at 100% on both monitors. The `preview-survivor-mixed` case withdraws the
150% head from that same timing preview. It independently samples both roles
at their original raster densities, then verifies that the relocated role
receives a 100% preferred scale and that both original roles present new frames.

All three cases require the isolated two-head fixture. Live continuation
requires a normally oriented, 100% survivor at the logical origin and two
quiescent original roles. The mixed test permits only the known mode change
and preserves the departing head’s scale and timing until withdrawal. It
does not enable general mixed-density mode switching. Arbitrary physical
hotplug, seat changes, a rotated or high-density survivor, reconnect,
and real-driver recovery are not certified by these tests.

The opt-in `preview-rotate-removed` trial tests a Virtual-2 disconnect while
its original mode is previewed at a software 180° orientation. Both
outputs remain at 100%; the kernel plane stays Normal. The operator must
see the original right Wayland output adopt 180° and match its newly
painted B10 frame to an ordered flip on the same CRTC before disconnect.
The surviving left route and logical geometry are unchanged. The trial
then requires new frames and callbacks from both original windows and
the original console restored. This case does not cover rotating the
surviving monitor or production hardware.
