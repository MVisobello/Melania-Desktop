# Protected output after system wake

This disposable, one-output QEMU test builds on the graphics-retirement
test. It does not reopen the retired client lease. The wake probe opens a
separate verified seat/DRM lease, checks the display route and constructs
a fresh black-only presenter.

The compositor verifies opaque black pixels in both buffers and requires
the matching kernel scanout acknowledgements for the same connector.
The serial artifact must contain the fresh lease marker and exactly the
two ordered `MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK` records before
coverage is recorded. Termination restores the original console route,
not the old Wayland session. The old lease remains revoked.

This is evidence from the renderer and KMS inside the guest, not a
screenshot of the host's visible output. Independent visible-pixel capture,
real locker authentication and recovery of normal input and applications
are separate tests. This probe cannot establish coverage on multiple
monitors or certify any physical GPU.
