# Verifying native compositor quiescence before suspend

This test isolates retirement of the old graphics lease. It uses two real
Wayland SHM clients and a single virtual KMS output in a disposable QEMU
guest. It is not a native login or a test of a physical computer.

The bridge first accepts two KMS presentations and drains the old
presenter. Once logind announces sleep, the reactor closes normal input
and presentation admission. While the delay inhibitor is still held,
the worker must stop and return a read-back receipt for the original
connector, encoder, CRTC and mode. The reactor checks that receipt and
releases the old seat-owned DRM descriptor. Only then may it finish the
delay-inhibitor handoff.

The guest's boot ID must remain unchanged, its kernel must show an
ordered deep suspend entry and exit, and the host must observe QEMU's
ACPI suspend and wake. The independent clock gap must also fall inside
the fixture's accepted interval. Check the workflow's serial artifact
for two pre-suspend client acknowledgements, then
`MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true` and
`MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true`. No additional
client acknowledgement is allowed after quiescence.

The fixture ends without readmitting ordinary input, rendering an
authenticated unlock or replaying applications. A separate protected
wake test is required to exercise a new graphics lease. Neither test
changes the default compositor or certifies Debian/Mint on real
hardware.
