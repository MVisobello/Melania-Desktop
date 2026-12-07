# Named absolute input on a rotated output

The disposable multihead SHM diagnostic accepts an explicit
`MELANIA_ABSOLUTE_OUTPUT` udev property on an absolute pointer device. The
value names one connector in the current DRM-verified inventory. It is not
inferred from a friendly display name, size, order, or aspect ratio. Unknown
or malformed bindings do not fall back to a desktop-wide pointer. Unbound
pointers retain their existing path.

Coordinates are obtained from libinput in that connector's raw raster, then
mapped into the upright logical desktop with the inverse of the exact
renderer projection. Preview or rollback uses the new validated projection;
the old cursor's device cannot press again without a new correctly mapped
absolute motion. A release of a previously accepted press still belongs to
its original device.

The isolated test assigns a real guest USB tablet to Virtual-2, starts that
head at 150% and 270 degrees, then checks the right client's actual Wayland
enter, motion and leave at logical coordinates and independent framebuffer
readback. This is not hardware touchscreen support: touch events,
display-to-device discovery, and the normal session remain unchanged.
