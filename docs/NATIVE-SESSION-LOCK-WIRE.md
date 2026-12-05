# Native ext-session-lock-v1: wire milestone

Smithay 0.7's SessionLockManagerState and SessionLockHandler are now wired
into the native experimental bridge. The manager is created only for an
explicitly opted-in, headless disposable QEMU run, visible only to a test
locker whose actual kernel SO_PEERCRED PID matches the expected child.
Ordinary and IME modes remain unchanged; native production login remains
disabled.

The trusted test client requests a lock and assigns a lock surface to the
advertised virtual output. The bridge enters LockRequested, revokes ordinary
input and selection focus, retains SessionLocker and configures the correct
logical size. The client acknowledges and commits a synthetic SHM buffer;
the bridge consumes and releases that buffer, never routes it to the normal
desktop, and drops SessionLocker because the headless test has no live
protected KMS receipt. This sends finished, not locked. The test verifies
both events on a separate process and also verifies the manager is hidden
from a different kernel peer. Invalid unlock never changes the reducer.
This is intentionally a one-shot protocol probe; it does not support a
second independent locker or production resource lifecycle.

The pending request cannot grant authentication or count a configured
surface as a protected presentation. The separate QEMU blackout and
input-isolation experiments are prerequisites, not proof of secure lock
when combined. This milestone does not render a lock surface, authenticate
PAM, grant focused input to a locker, handle client death with a real
blackout, or implement an authenticated unlock. Native login remains off.

Next acceptance: integrate the existing KMS coverage receipts with a live
lock scene, suppress all normal scene presentation while pending/locked,
prove black fallback on output changes and locker death, handle input
grabs, capture and clipboard/IME isolation, render correctly sized lock
surfaces and route input only to the authorized locker. Send locked only
after actual verified protected scanout on every active output. Integrate
an established PAM locker and test protocol-authorized unlock.

Upstream API: https://docs.rs/smithay/0.7.0/smithay/wayland/session_lock/

## Authentication is separate from the Wayland request

A compositor-owned socket can identify its chosen locker connection, but
cannot prove that PAM accepted the user's credentials. Upstream swaylock
documents a signal-based unlock mechanism; the standard distro binary's
Wayland request is therefore insufficient on its own. See
[swaylock(1), Signals](https://github.com/swaywm/swaylock/blob/master/swaylock.1.scd).
Until a trusted local authentication path exists, keep the desktop sealed
and do not treat a Wayland request, ready notification, process exit,
timeout, or logind notification as authentication.

The wake gate no longer has a lease-only unlock method. Unit tests cover
a second suspend while still locked: previous sleep and KMS receipts
are rejected, every currently active output needs a new protected
presentation, and normal input stays blocked. A future authenticated
resume must verify the normal scene on every active output before opening
ordinary input. This change contains no live PAM or desktop replay.
