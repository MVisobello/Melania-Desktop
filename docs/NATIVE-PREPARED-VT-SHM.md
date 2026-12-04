# Prepared VT switch, retained Wayland SHM trial

The one-output, CPU/SHM QEMU bridge can explicitly prepare one handoff.
On VT1 it requires an idle real client with a verified framebuffer and
no waiting presentation. Preparation suspends input, clears focus and
selections, invalidates the old presentation epoch, stops the renderer,
verifies rollback and releases the DRM descriptor through libseat.

The isolated test switches the kernel to VT2 and back. Only an ordered real
libseat pause/activate allows reacquisition. The new descriptor must have
the same character-node identity, DRM master, and the original connector,
encoder, CRTC, full mode and viewport. The compositor must obtain a real
scanout ACK for the retained SHM scene without sending a duplicate
Wayland frame callback. Only then can it re-enable input and dispatch the
same client's next commit. No client reconnect counts for this test.

An unprepared pause, a relevant GPU uevent, missing output, timeout or
failed rollback still closes the trial. This is not arbitrary VT/GPU
recovery, hardware coverage, a multi-monitor session, or a supported login
backend. It does not change the Labwc fallback or native readiness marker.

The separate experimental idle-loss case omits the prepare signal. It
requires the original presenter to report kernel DRM-master loss, not
successful rollback and not an unrelated renderer or I/O error. After
the old descriptor is released, it requires the original framebuffer
as well as the original full route before the new presenter starts.
It is exercised in a dedicated focused VM, separately from prepared
switching. Loss with an in-flight frame and physical/production use are
still outside this contract.

The separate pending-loss trial switches VT after the second real
kernel page flip, but before its presentation receipt reaches Smithay.
Only the copied SHM client buffer/role is retained; the original ticket
and receipt are discarded. The returning client gets one callback for
that commit, only after the new presenter has replayed and confirmed the
scene on a new lease. This is a bounded test for an outstanding Wayland
presentation transaction, not arbitrary asynchronous DRM event recovery.

### Idle switch with two retained toplevels

The separate `dual-idle-vt` focused case holds two distinct XDG toplevels from
the same real Wayland connection after their first copied SHM commits. There is
no prepare signal or further commit while the VT switches. The compositor must
preserve both original surface resources and a settled scene; it may only resume
input after a newly acquired CPU KMS presenter confirms the retained scene.
The same client then submits updates on both surfaces, with one callback per
commit and no extra callback for the retained repaint. The receiver checks the
two distinctive client pixels in the submitted scanout image, along with kernel
framebuffer/route evidence, before and after the switch. This does not claim
physical hardware, concurrent Wayland clients, dynamic layouts, GPU buffers,
multiple outputs or any session login support.

### DRM master versus stale route readback

A connector/encoder/FB_ID readback is not DRM master proof. The idle socket
guard uses the same kernel master query on both sides of the route check for
persistent CPU and GBM paths. When seatd revokes master during that read, the
typed kernel verdict survives the socket reader and can enter the separately
guarded VT recovery path. A foreign route while master is still held, or a
device/descriptor failure such as ENODEV, still fails closed and cannot
authorize replay. Persistent GBM now also checks master before modesets, flip
retries, acknowledgement and rollback; this does not enable GBM VT replay.

### Idle switch with a newly created GBM/EGL renderer

The separate `gbm-shm-idle-vt` disposable-VM case exercises the same two
copied SHM toplevels, with a CPU-composited snapshot uploaded to a real GBM/EGL
scanout renderer on each lease. Only CPU pixels and live Wayland roles survive
the pause. Before the bridge resumes input, a new EGL renderer and new GBM
framebuffer must show both fixture colors in the bound GPU target and confirm
the new live kernel route; the old renderer must have left with typed DRM
master revocation. Both windows then continue submitting frames on the same
Wayland connection. This does not cover imported client DMA-BUF, direct GPU
retained-window replay, multiple outputs, or any native login path.

For the direct retained-window renderer, the verified, all-SHM recovery cache
can now stage a fresh layout and a set of immutable source pixels together.
It refuses a missing or DMA-BUF-only source, a changed stack or visibility,
or geometry that would need clamping. The real QEMU SHM context-recreation
path uses this plan, checks the exact rebuilt texture keys and revalidates
kernel master and routing before replacing the renderer and layout. Its
later scanout is a context-recreation check on the **same lease**, not direct
retained-window replay across a VT switch.

The independent `direct-shm-only` diagnostic isolates the next prerequisite.
The compositor routes each XDG window's owned SHM upload through the retained
GBM renderer without enabling the legacy client DMA-BUF mode. The Wayland
client checks the registry throughout the run; the GBM worker also rejects
DMA-BUF texture updates. The test requires the two fixture colors in the bound
GBM target and real KMS, unique callbacks and verified release of each role slot
at retirement. No VT switch is asserted by this diagnostic.

The separate `direct-shm-idle-vt` case uses the persistent direct renderer
between two real, otherwise idle, VT epochs. The bridge records the actual
slot and XDG surface identity, drains no stale job, joins the revoked
presenter, releases the old device and prepares the complete confirmed SHM
scene. It queues that plan as one compositor-only transaction on the fresh
epoch; there is no client DMA-BUF, old texture or old receipt to restore. The
new GBM target has to show both independent textures before first input,
and both old toplevels must continue with unique callbacks and a clean exit.
This still does not test active, DMA-BUF-backed, multi-output or physical VT
recovery.
