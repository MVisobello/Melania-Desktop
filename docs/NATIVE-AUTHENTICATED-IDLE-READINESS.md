# Authenticated native idle readiness calibration

The existing direct-SHM VM proof uses Wayland socket readiness instead
of continuously applying the fast frame-ack wait. This experiment extends
that comparison to the exact installed, non-root persistent Wayland
session already exercised through Greetd/logind. The reference architecture
is an event-driven backend (see [COSMIC's KMS backend device integration](https://github.com/pop-os/cosmic-comp/blob/master/src/backend/kms/device.rs)
and [Mutter's KMS contexts](https://github.com/GNOME/mutter/blob/main/doc/mutter-kms-abstractions.md));
no source is imported and no production entry point changes.

Run the paired disposable profiles from the same commit, one under each
validated branch prefix:

- `probe/packaging/native-greetd-wake/poll/<commit-prefix>`
- `probe/packaging/native-greetd-wake/ready/<commit-prefix>`

Both profiles must authenticate a non-root session, present the same 48
client frames including the idle/resume gap, return to Labwc, and release
the same KMS lease cleanly. After the final client teardown they wait for
the observed final KMS frame and collect a separate 12-second process
sample with no extra frame. The optimized profile must report actual
listener and Wayland client FD wakeups; the polling control must not.
The faster wait still applies when a presentation or client receipt is
pending. A shutdown signal or ownership check is bounded by the existing
idle fallback.

Compare only reports with the same exact checkout, cloud image digest,
Rust lock hash, authenticated installed executable digest, and DRM mode.
If any identity differs, neither arm has the expected presentation
evidence, or the measurements were taken on materially different
runners, do not report an optimization. Missing GPU engine counters are
unavailable, never zero. A single paired VM calibration does not prove a
general improvement or performance on physical cards; use the separate
before/after [resource procedure](NATIVE-RESOURCE-BASELINE.md) for a
release claim. Labwc is unchanged and remains the default.
