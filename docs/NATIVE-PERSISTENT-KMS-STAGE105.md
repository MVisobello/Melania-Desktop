# Melania Native — Stage 105: signal-terminated persistent DRM/KMS experiment

This increment removes the **fixed number of presented frames** and the
**fixed-duration Wayland test loop** only in a new opt-in, isolated QEMU
one-process mode. The existing 12-, 14- and 24-frame QEMU acceptance scenarios
remain deliberately unchanged.

## Actual runtime implementation

The Smithay/libseat Wayland event loop can now continue dispatching after
the 24th frame for as long as it receives real client scene damage. Rather
than a synthetic timer-driven raster loop, frames are damage-driven and
back-pressured to one in-flight KMS submission; idle periods do not trigger
continuous busy-painting.

The in-process Rust DRM presenter retains the VM's two scanout framebuffers
and selected CRTC, listens for complete `MLF1` frame messages, requires
kernel page-flip/vblank and framebuffer/connector verification for every
asynchronous presentation, and sends `MLA1` only after the real kernel
checks. In persistent mode it accepts a clean EOF **only at a complete
frame boundary**. It then rolls back the original connector/CRTC and releases
its owned kernel framebuffer resources. EOF mid-header/pixel frame is fatal. Clean EOF with zero frames is
also safe: no modeset took place and resource restoration is a no-op.

The Wayland loop registers safe SIGINT/SIGTERM handlers (signal-hook) instead
of an unconditional test deadline. On a signal it:
1. stops enqueuing new frames;
2. drains an already-submitted DRM flip within four seconds, rejecting a
   stalled/failed flip;
3. revokes presentation permits;
4. stops and joins the sender, causing the receiver to observe EOF;
5. joins the DRM presenter (which attempts **verified CRTC restoration**);
6. closes the original DRM device through libseat only **after** the join.

The error path already uses the same conservative worker/join/rollback/close
sequence, and no panic or timeout is reported as successful shutdown.

## Real QEMU regression

`scripts/melania-qemu-native-guest.sh` now starts the existing one-process
server with `MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU` and **no**
sender/receiver frame target. It drives the real client through 24 verified
Wayland/DRM kernel frames, checks the compositor is **still running** after
the 24th, delivers SIGTERM, and requires real connector/CRTC rollback,
kernel event receipts and libseat release before claiming success.

## Limitations and safety

The new path is **not installable as a native login compositor**:
- It only activates inside a disposable QEMU VM with explicit consent,
  dedicated Linux VT and existing DRM/libseat checks.
- The hardware path still uses the QEMU output's two fixed 1280×800
  dumb buffers; these are not a production multi-monitor, per-output GBM
  swapchain with atomic modesetting.
- It does not yet recover GPU ownership after VT pause, manage Xwayland/IME,
  reconfigure real monitor modes, or establish a secure display-manager
  session. Those require dedicated implementation and physical hardware QA.

The current practical Melania session still uses labwc. Leave
`NATIVE_SESSION_READY=false`. No COSMIC GPL source is imported; Melania
uses Smithay public APIs and original MIT-licensed Rust.

### Seat epoch during shutdown

SIGINT/SIGTERM may race a queued libseat pause or udev GPU change. The
compositor stops dispatching client work and user input, but services the
seat and udev sources before checking the live DRM descriptor and accepting
the last in-flight receipt. A revocation goes through error cleanup rather
than reporting a clean shutdown. The normal QEMU acceptance path requires
an ordered sequence: live-seat quiescence, verified identity after rollback,
device release and successful shutdown. This does not constitute a physical
VT re-acquisition or a simultaneous loss-injection proof.

### Shared libseat DRM lease for recovery

The persistent Wayland path and the read-only VT reacquisition probe now use
the same libseat DRM lease. Acquisition accepts an optional expected kernel
node identity, closes a rejected descriptor through libseat, and only lends or
duplicates the descriptor while both the seat and the identity remain valid.
The Wayland bridge checks that lease before promoting a presentation receipt;
the probe releases the old lease before acquiring a new one and rebuilding
GBM/EGL and DMA-BUF import. The existing worker join and rollback ordering is
unchanged. This is the descriptor-ownership step, not live Wayland recovery:
a real VT pause still revokes the running bridge, and native login remains
disabled.

### VM regression: DRM change with an in-flight receipt

The full QEMU suite now has a separate negative scenario. An actual Wayland
client supplies a frame; the CPU KMS receiver verifies the kernel's scanout
and waits without sending its receipt. After SIGTERM enters the bounded drain,
the guest sends a targeted kernel DRM change uevent via udevadm on the leased
card. Acceptance requires observed revocation, cancellation without a frame
ACK, CRTC restoration, presenter join, libseat release and nonzero compositor
exit. The positive shutdown test remains unchanged. This covers the udev
event path on a disposable VM; it does not physically unplug a monitor, switch
VT or prove that a new lease can resume the same desktop.

### Presenter startup boundary

Starting the embedded presenter now builds its transport worker, optional
GPU sender and Rust thread as a single staged result backed by a verified
live lease. A thread creation failure drops the staged transport and leaves
the outer bridge in charge of releasing the original lease. The bridge
publishes the new resources only after startup succeeds. This factors the
startup path for a future VT recovery; a started thread is not a verified
first frame and does not authorize restoring client input after a pause.
### VM read-only seatd round trip

The full native harness also drives the guest kernel from VT1 to VT2 and back
using VT ioctls, waiting for the actual libseat pause before returning to VT1.
The read-only probe must release its old lease, open a fresh descriptor for
the same device, rebuild GBM/EGL and DMA-BUF import for every preserved output,
and verify connector routing and exact timing again. The QEMU-specific
receipt cannot satisfy physical acceptance, and the Wayland bridge does not
yet keep client sessions across this transition.
