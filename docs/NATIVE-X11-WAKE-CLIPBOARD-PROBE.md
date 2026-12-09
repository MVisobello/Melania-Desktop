# Post-S3 XWayland clipboard diagnostic prerequisites

This branch supplies the two GTK payload endpoints and an artifact verifier.
It does **not** open runtime access or claim a successful transfer.

Ordinary X11/Wayland clipboard activation is gated by the ordinary
presentation token. That gate must stay revoked during this diagnostic.
The next isolated runtime lane needs a separate short-lived capability
scoped to the two original role/client IDs, first proven by the existing
two-head PAM and F9 proof. Do not reuse the normal clipboard token.

1. Before arming, clear the real old data-device source and proxy selection
   and prove it is absent. Pin exact original Wayland client credentials and
   the original X11 connection/kernel PID, not just `DISPLAY`. Require a
   fresh per-run 128-bit nonce from the disposable harness, never emitted as
   plain evidence. GTK arms only on F10 and X11 only after the actual F9
   same-client X round-trip. No automatic copy or paste at launch.
2. Scope forwarding to CLIPBOARD, one route and owner at a time: native
   Wayland F6/selection → X11 F7/selection request → matching GTK async
   completion, then reverse, using newly owned text with distinct values.
   No PRIMARY, DnD, files, binary data, changes to the main event loop or
   ordinary data-device/keyboard grants. The GTK reader refuses local
   clipboard ownership, repeat reads, and stale or mismatched content.
3. On each direction prove the owner resource and requestor are the pinned
   peers before forwarding the live descriptor. Emit owner/request receipts
   from actual protocol callbacks, not observation of keyboard input alone.
   On deadline, dead peer, device/DRM lease loss or user change, clear the
   temporary offer/FDs and revoke; compare both original peer identities.
   Close before the existing ordinary lease-revocation receipt.

Smithay 0.7's `XwmHandler::{new_selection,allow_selection_access,send_selection}`
receives the WM ID and target but does **not** expose the selection owner or
requestor XID to the compositor in these hooks. Internally the XFixes event
contains its owner and the X selection request contains its requestor.
Focus or the WM ID alone cannot distinguish multiple processes behind
that XWayland connection. Do not implement authorization using those
hooks alone. Evaluate a narrow owner/requestor capability at that seam
(with an independent XRes/process check or exact fixture isolation) and
only dispatch a bounded XWM selection source while the scope is live.
Keep the permanent F9 proof unchanged.

The offline evidence test requires one fresh pre-generated nonce, two
original pinned PIDs/start times, accepted PAM and fresh F9 KMS markers,
actual owner/requestor-bound text transfer receipts for each direction,
exact per-peer payload hashes on the actual GTK read callbacks, and all
events in order inside a 12-second monotonic cap. Both individual client
logs and the bridge log must come from the same exact guest. The current
Xvfb smoke tests only the real GTK F9/F10/F6 gating and self-read refusal;
it is not a two-way transport or VM proof.

## Independent X11 resource check

The separate XRes probe implements the identity check that ordinary
Smithay selection callbacks cannot provide. It matches XRes 1.2's
server-side resource base/mask and **local** client PID to the already
pinned main X window, while checking the kernel process start time. A
GTK clipboard owner or requestor may be a hidden window, but it must come
from that exact X connection, not just another connection with the same
PID. The helper also rejects synthetic SelectionRequest events, rechecks
selection ownership, and accepts only UTF8_STRING on the specified
CLIPBOARD selection. It is not linked or packaged into the compositor.

The small Xvfb fixture exercises two actual X selections in opposite
directions, a different connection in the same process, a wrong PID or
start time, a synthetic request, and the dead peer. This is only an
X-side capability check, not QEMU, Wayland transfer or S3 evidence.

For the next QEMU runtime step, a test-only selection broker can receive
the real X server requestor event while it temporarily owns CLIPBOARD, and
validate the original X selection owner before and after the reverse
request, using this helper. The broker must be bound to the exact original
Wayland resource by a private, bounded per-wake capability. A valid XRes
result does not itself open any data device, graphics seat, keyboard or
clipboard access, and does not replace checking that the compositor's
original mapped top-level is still live. The proof still needs both
actual original GTK↔Wayland transfers in the guest, independently of this
Xvfb result.

## Integrated, disposable test profile

The separate runtime candidate launches the XRes broker only from the
already authenticated and independently captured original-client F9
callback, never in the normal Wayland loop. A selected mounted GTK binary
must be the original kernel-credentialed Wayland client; XRes independently
pins the original X GDK connection for its hidden owner/requestor windows.
The temporary clipboard path uses the genuine Wayland data source/offer
and real X selections. F10/F6/F7/F11 are explicit fixture control events
sent only to the scoped target; the proven original F9 remains real USB.

Only the exact fresh synthetic text crosses this path, once per direction.
The broker's standard X11 refusal sends no property bytes to another client.
At completion, the original X11 client relinquishes its own temporary
selection, the temporary Wayland selection is cleared, both are confirmed
empty, and normal seat/input/clipboard revocation remains in force. The
private proof terminates on state/identity/lease change, a duplicate or
invalid request, or the 12-second monotonic cap. There is no change to the
authentication window, normal login or public clipboard policy.

For Wayland receipts, the resource field is the exact retained original
surface that anchors the kernel-credentialed client; Smithay's selection
wrapper does not expose its internal source resource ID. Only that exact
client can set/request the scoped clipboard under the temporary focus.
For X11 receipts the resource field is the actual owner/requestor XID.

The distinct USB profile drives actual absolute tablet clicks on the two
retained slots, then receives F10 arm, Ctrl+C/Ctrl+V, and F11 cleanup events
through QMP's emulated USB HID devices and the guest's libinput. Its
clipboard-control profile refuses diagnostic F6/F7. Physical click is used
for focus selection only; no ordinary pointer dispatch or unrelated keys
are admitted. Each exact Ctrl down/key down/key up/Ctrl up sequence is
checked while the expected original window has focus. Both logs require
seven ordered scoped gestures between the existing post-PAM proof and
revocation, with the same payload and end-to-end transfer checks as before.
This is virtualized USB exercise, not physical hardware qualification.


The host waits for a new guest click-focus receipt per stage before sending
the first keyboard edge. The receipt is produced only after the actual
tablet press/release and exact target keyboard focus, since QMP command
completion alone cannot order events across two separate USB HID devices.
Both logs enforce the monotonically ordered WAIT → CLICK_FOCUS → DELIVERED
sequence and reject reused or out-of-order receipts.
