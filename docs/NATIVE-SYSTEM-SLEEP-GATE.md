# Native graphics system-sleep gate

A VT switch and a system suspend are separate events. The Rust clock
probe reads Linux `CLOCK_BOOTTIME` between two `CLOCK_MONOTONIC`
readings. An increase in the *lower bound* of their offset, large
enough to exclude sampling skew, is evidence of time spent asleep.
Wall-clock/NTP changes, stalled tasks and VT switching are not evidence.

The gate is a prerequisite, not a production feature. It has no hardware
or D-Bus side effects, does not initiate sleep or open DRM, and is not
yet wired to the native Wayland session. It models these obligations:

1. On a trusted prepare-sleep event, stop ordinary input and revoke the
   current presentation ticket before releasing the real delay inhibitor.
2. On wake, correlate the two clocks. Even a canceled or unproven sleep
   attempt must not resume the old lease.
3. Admit only a new active presentation epoch and a fresh connector
   inventory. Reacquire and redraw protected content on every active
   output; a receipt from an old lease or another output cannot unlock it.
4. Keep ordinary input closed until the real lock service authenticates
   on that same generation. Lost event source or topology during this
   transaction is fail-closed.

Tests exercise genuine clock reads and the state transitions. They do
not suspend the host. A physical acceptance run must record an actual
sleep interval, reconstruct the graphics lease and input, verify
multiple display receipts, and exercise an authenticated lock and
application reopening/continuity before changing any release gate.

For passive evidence collection on an already-authorized test machine,
run `cargo run -p melania-native --bin melania-native-sleep-evidence -- 120`.
The timeout is awake time; it does not initiate sleep or repeatedly wake
the machine. Exit 0 means the kernel clock showed a real suspended
interval, exit 2 means no interval was proven, and exit 1 means sampling
failed. This does not certify applications or displays after wake.

The separate read-only logind observer can use the fixed system-bus
socket, pin logind's unique name, read its initial prepare state and
subscribe to `PrepareForSleep`. A changed owner or broken stream makes
that instance permanently untrusted. A private D-Bus integration test
exercises ordered prepare/resume events, sender isolation and owner loss.
The compositor still needs to connect this observer to its seat/DRM loop
and acquire/release a bounded delay inhibitor in the real session.
