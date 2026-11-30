# Window thumbnails: compatibility boundary

The Zena package uses labwc 0.7.1 / wlroots 0.17. Its foreign-toplevel
management interface supplies window identity and actions, not window pixels.
The panel deliberately uses the application's real icon and title for that
backend. It must not crop an output screenshot: that may include another
window or private content, and cannot capture an occluded/minimized window.

The Smithay nested backend already has a per-window GPU capture IPC and
the single-window and grouped hover paths request those captures. That path
is independent of labwc.

Upstream labwc 0.20.0 describes initial toplevel capture support:
https://github.com/labwc/labwc/releases
The relevant protocols are ext_foreign_toplevel_list_v1,
ext_foreign_toplevel_image_capture_source_manager_v1 and
ext_image_copy_capture_manager_v1. Presence of an output capture manager
alone is not enough. See:
https://wayland.app/protocols/ext-image-capture-source-v1
https://wayland.app/protocols/ext-image-copy-capture-v1

## Next implementation gate

- Build the newer backend and its wlroots dependencies in a private preview
  prefix (not by replacing the user's system packages).
- Bind the advertised per-toplevel protocols and use a stable protocol
  identity; never guess a window from a duplicate title.
- Capture into bounded client-owned buffers, scale the result, stop capture
  on hover exit, window close or capability loss. No host capture, no
  screenshot persistence outside the private session runtime.
- Verify with two overlapping distinct patterned clients and a minimized
  client: the resulting image must belong only to the selected window.
- Retain the informational fallback for unsupported, denied or failed capture.

This document does not claim that labwc image capture has been implemented.
The stable Zena package must not require a compositor upgrade merely for
thumbnail presentation.
