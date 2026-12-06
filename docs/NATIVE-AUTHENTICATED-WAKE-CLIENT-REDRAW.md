# Authenticated wake: one client-owned redraw

This isolated QEMU diagnostic extends the retained-window wake test. After
the protected frame and authenticated restored frame are independently
captured, an injected USB key reaches the same Wayland toplevel. The
client submits a new SHM buffer on that role. The compositor must present
that buffer through KMS, and QMP must observe the changed content before
the client receives its Wayland frame callback. The other restored window
must remain unchanged.

This is evidence for one frame after a virtual suspend-to-RAM cycle, not a
general resumed Wayland presenter or physical hardware validation. It does
not admit the revoked pre-sleep renderer or change the default session.
