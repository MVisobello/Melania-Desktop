# Isolated same-client DMA-BUF after protected S3

This is a proposed additional Forky/QEMU retained-dual case. The ordinary
SHM-only and local-import cases are unchanged. The new proof must never be
accepted for shipping desktop, XWayland, or physical GPU readiness.

The new transport helper (`melania-native/src/bin/qemu_s3_dmabuf/client_transport.rs`)
is meant to be included by the existing two-window fixture. The acceptance
oracle (`scripts/verify-qemu-s3-client-dmabuf.py`) reads independent QMP and client
logs plus compositor serial and captures; its Python tests use synthetic
receipts only. Neither file changes the existing runtime path on its own.

## Isolated hardware presentation milestone

With `MELANIA_QEMU_SLEEP_CLIENT_PROTOCOL=enabled`, the retained right
client stages old async params before sleep. After genuine Forky S3,
both black fronts, PAM denial/acceptance and scoped input, it checks that
old params fail nonfatally, then attaches a distinct GPU buffer to the
same surface. This **replaces**, not follows, the post-wake SHM redraw
so the QMP oracle's expected new pixels cannot originate from SHM.
The protocol import is checked for the exact object, then the live KMS
renderer samples those same DMA-BUF planes directly. Neither ordinary
input nor the ordinary DMA-BUF presenter can be reopened.

The dedicated host marker `MELANIA_QEMU_S3_SAME_CLIENT_DMABUF_KMS_PASS`
requires a distinct right DRM front, routed flip, both-head independent
QMP capture, and exactly one subsequent release and callback for the
new buffer's client transaction. The old left front remains byte-for-byte
unchanged across the two scene captures. The protocol-only milestone
remains available as the earlier commit `57654999` and is not sufficient
for this marker. The generic synthetic oracle below is separate;
this lane's executable acceptance lives in the Forky sleep runner.

## Opt-in pre-S3 client evidence

`MELANIA_QEMU_SLEEP_PRE_DMA=enabled` additionally asks that same original
client to commit a different GPU-backed buffer before entering S3. Only
the pinned right surface may submit it, in the existing live presenter
lease and at its retained dimensions. The KMS worker directly samples
the DMA-BUF planes, checks one right-only routed event and exact readback,
then holds the front for private QMP capture. It deliberately repaints the
original SHM recovery backing and retires the pre-sleep GPU resources.
The three distinguishable right frames are pre-S3 GPU, restored SHM, and
post-S3 GPU. This is same-connection resume with new buffers, not retention
of an old GPU allocation, a continuously displayed image through sleep,
or a claim about a production seat.

## Wire and render seam (base a32139c7)

1. Include the helper in `qemu-continuous-two-windows.rs` with
   `#[path="qemu_s3_dmabuf/client_transport.rs"] mod s3_dmabuf;`. Keep its
   existing connection, original two toplevels, and pre-sleep SHM scene.
   Extend registry dispatch only inside the new host+guest opt-in. Track
   temporary global names and `wl_registry.global_remove`. Dispatch
   `zwp_linux_buffer_params_v1.created` via
   `event_created_child!` opcode 0 creating `wl_buffer` user data; dispatch
   `failed` distinctly, and treat any unsolicited event as fixture error.
   Build old unused params from the original filtered advertisement before
   suspend, without attaching them. The compositor must disable that global
   before release but keep its bookkeeping until its bound params are gone.
   Immediately after independently proven replay and authenticated right-role
   input, the same queue submits old parameters using fallible `create` and
   requires one `failed` on that same connection. No `create_immed`: Smithay
   makes its failure a connection-fatal protocol error. Then allocate a new
   XRGB8888 linear image with the new global and wait for its `created`
   before committing to the original right `WlSurface`. Keep both GBM owners
   until their respective completion; await exactly one frame callback and
   release for the new object, on the same connection. A later second
   allocation or duplicate completion is outside this proof.
2. In `wayland_bridge.rs` create an explicitly isolated
   `QemuWakeDmaBufSlot` separate from `client_dmabuf_*` and
   `QemuWakeFrameSlot`. Locate exactly the original retained role and Wayland
   ClientId; use Smithay 0.7's
   `DmabufState::create_global_with_filter` to advertise only to that peer,
   once for pre-sleep params and with a distinct ID after authenticated
   replay. Use `ImportNotifier::client()` to verify the requester and record
   that actual peer/surface against the epoch and exported global ID. Do not
   permit any pre-sleep scratch request to enter ordinary presentation;
   detach/disable before retirement. The wake import branch of
   `DmabufHandler::dmabuf_imported` precedes its ordinary-epoch early return
   but is fully separate: a known old global gets `notifier.failed()`; a
   fresh global requires the exact peer, scoped epoch, right geometry,
   explicit XRGB8888+LINEAR single-plane format, empty one-use slot, and
   live stage gate. Every other request fails. Destroy stale epochs on
   teardown only after disabling them (existing bound params may need to
   complete with the standard nonfatal failure).
3. Maintain the ordinary guard permanently revoked, lifecycle seat inactive,
   no listener accept, no ordinary input or DMA-BUF global and no unrelated
   capture. Use the existing scoped observer in
   `native_gbm_dual_wake.rs::render_black_cohort` and the
   `probe_qemu_authenticated_wake_redraw` dispatch shape (not its SHM commit
   interpretation). Resolve the precise submitted `wl_buffer` object once,
   require the retained same surface and exactly one frame callback, then
   import its DMA-BUF into the *wake KMS renderer's context* rather than
   sending an EGL texture from the validation importer to another context.
   Widen the isolated `QemuWakeRedraw` input via a distinct
   `Shm(RetainedShmPixels) | DmaBuf(Dmabuf)` enum or a separate operation. The
   right-only draw currently replaces a CPU SHM scene entry; for DMA-BUF
   use the retained original geometry and left texture plus the new imported
   right texture directly, with no SHM/readback intermediary for rendering.
   Keep the existing quiet event queue check, real right-only flip/vblank,
   exact old/right/left framebuffer readback, and QMP capture revalidation.
   Send `wl_buffer.release` and callback only after the capture and guard
   recheck; drop the temporary renderer/slot and revoke scope even on error.
4. Add a separate runner case. Reuse its signed guest image, temporary
   authenticated fixture permissions and kiosk guard, not a host device.
   The current two-window client runs in the isolated guest independently
   from the ordinary-account server; renderer helper refuses a second master.
   Pass an explicit new host-validated opt-in, require it at each layer,
   and add a separate QMP capture stage that captures BOTH scanouts before
   acknowledging. Emit precisely the oracle's markers from actual state
   transitions. Save separate client log, compositor serial, QMP & PPM
   evidence; preserve the mandatory original black pixel capture, real S3,
   PAM denial/accept, right input, both fresh replay acknowledgments and
   guaranteed console/ACL restoration. The oracle is additional, never a
   replacement for the existing wake observers and release checks.

## Distinct compositor and wire identities

Smithay 0.7's `DmabufGlobal` has opaque equality and no exposed Wayland
registry name. Bind the actual object to the server's scoped epoch and
locally assigned export ordinal; emit `epoch`/`export` only from that pairing.
Let the client independently log the real pre-sleep global, its removal, and
the distinct numeric registry name of the fresh advertisement. A backend
may send a bare removal notice to a client that never received the filtered
advertisement. This is not a grant. Do not copy IDs across logs by convention
or trust client-supplied names for server admission. Join the evidence on
the actual retained surface ID, the freshly allocated server-created Wayland
buffer ID, and the frame ordinal, while checking the original server
`ClientId` and scope separately.

## Scope of the first implementation

The current two-head worker and the S3 retained scene are SHM-only. The first
positive case described above proves a fresh accelerated submission
**after** wake on the same pre-suspend connection/surface, and nonfatal
refusal of stale params. It does not show uninterrupted accelerated
presentation before and after suspend. Proving that additionally needs a
real pre-suspend DMA-BUF render receipt on the original role, then a confirmed
SHM replacement for retention or explicit device-independent snapshots; do
not represent a create event or held GBM allocation as a prior display frame.
