# Native compositor resource baseline

The collector reads one already-running Linux compositor through `/proc`.
It does not start Melania or alter GPU, VT, power, or output state. Measure
only an authorized test session with known backend and build SHA.

```sh
python3 scripts/measure-native-resources.py "$COMPOSITOR_PID" --seconds 60 --workload idle
python3 scripts/measure-native-resources.py "$COMPOSITOR_PID" --seconds 60 --workload active
```

Record identically configured outputs, modes, scaling, driver/kernel, load
and verified presentation cadence before and after each change. For idle,
leave the same scene visible with no ongoing client animation; for active,
drive the same repeatable window workload for the full sample on both
builds. Repeat samples. CPU is percentage of one core (a multithreaded
process can exceed 100%). RSS and PSS are endpoints, not peaks. DRM engine
time is per measurable DRM client and engine; a repeated FD is counted
once. Missing permissions, unsupported counters, or changing engine
inventory do not mean zero GPU use. These are not whole-machine power
measurements. Compare frame timing separately: reducing resource use
by dropping frames or lowering output refresh is not a pass.

Report disposable VM measurements separately from Debian/Mint on physical
DRM hardware. The collector does not imply the native session is ready.

## Repeatable before/after comparison

`compare-native-resources.py before.json after.json` accepts records with
`schema: 1`, a full `commit` SHA, a shared `context`, and `samples.idle` /
`samples.active` arrays. Do not mix QEMU and physical hardware results.
Match the machine/configuration label, kernel, driver, native backend,
workload ID, duration in seconds, and active target in millihertz. Specify
all active outputs in the same order, with connector, width, height,
refresh in millihertz, scale in 120ths, orientation and x/y placement.

Each sample stores the collector's complete output under `resources`, and
a map `scene_presentations_ns` from output connector to the independent
KMS scene-presentation timestamp series. Use the same monotonic clock in the
collector and the trace. Count **new verified scene frames**, not vblank
alone, CPU rendering attempts, cursor-only commits or a Wayland frame
callback. Keep the trace array empty on genuine idle. A stationary scanout
can still refresh the same existing pixels. Record at least three
non-overlapping repetitions per workload and commit, with warm-up outside
the timed windows. Neither script creates the workload or verifies the
origin of externally supplied timestamps; the test harness must do that.

The comparison refuses changed context, duplicated windows, incomplete
output evidence, missed cadence and substantial frame-interval regressions.
It reports medians and deltas, not an automatic release pass. RSS/PSS
remain endpoint readings, not peaks. Unknown GPU or memory readings are
reported as `null`, never zero. DRM utilization is the sum of supported
per-client engine time for a process; it is not overall GPU utilization.
The comparison is not itself a benchmark run.
