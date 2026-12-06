# Rendering the retained desktop after authenticated wake

The isolated QEMU presenter keeps both owned scanout buffers pinned across the black frame, the authentication checkpoint and the first verified render of the copied Wayland scene. It reconstructs the GPU textures on the fresh renderer, then requires a routed kernel flip and independent readback before notifying the caller. A failed attempt does not restore ordinary input.

This layer equips a later guest integration. It does not by itself replace the black-only bridge, make the native login available, or qualify physical displays.
