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

## Reproducing the three idle pairs

Download each `native-installed-package-qemu` artifact and record the
SHA-256 published by GitHub Actions. Supply the two archives of each
pair to `scripts/verify-native-idle-calibration.py --pair POLL_ZIP
POLL_SHA256 READY_ZIP READY_SHA256`, repeating `--pair` for further
comparisons. The verifier rejects reused archives, mismatched identities,
missing frame receipts, or memory samples with the wrong cadence. This
checks the artifacts against their published digests; it does not turn a
VM diagnostic into a hardware result.

Exact diagnostic source: `cd562ce569c4a17e2783647280ea4deb901a470b`.
Percentages are of one CPU core over 12 seconds of idle following the same
non-root 48-frame test. Memory is process PSS, not system RAM use.

| Pair (poll / readiness) | CPU poll | CPU readiness | PSS change |
| --- | ---: | ---: | ---: |
| [1 poll](https://github.com/MVisobello/Melania-Desktop/actions/runs/48224398693) / [1 readiness](https://github.com/MVisobello/Melania-Desktop/actions/runs/48224395952) | 9.75% | 1.58% | −71 KiB |
| [2 poll](https://github.com/MVisobello/Melania-Desktop/actions/runs/48227633243) / [2 readiness](https://github.com/MVisobello/Melania-Desktop/actions/runs/48227631610) | 6.42% | 1.17% | +333 KiB |
| [3 poll](https://github.com/MVisobello/Melania-Desktop/actions/runs/48231895557) / [3 readiness](https://github.com/MVisobello/Melania-Desktop/actions/runs/48231897252) | 5.92% | 1.58% | +560 KiB |

The medians are 6.42% and 1.58% of one core. The sample has only three
pairs, PSS change is within 560 KiB in either direction, and GPU counters
were unavailable in all six runs. There is no under-load or hardware
claim here.
