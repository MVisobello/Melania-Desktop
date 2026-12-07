# Native compositor resource baseline

The collector reads one already-running Linux compositor through `/proc`.
It does not start Melania or alter GPU, VT, power, or output state. Measure
only an authorized test session with known backend and build SHA.

```sh
python3 scripts/measure-native-resources.py "$COMPOSITOR_PID" --seconds 60 --workload idle
python3 scripts/measure-native-resources.py "$COMPOSITOR_PID" --seconds 60 --workload active
# Optional, same interval per paired run:
python3 scripts/measure-native-resources.py "$COMPOSITOR_PID" --seconds 60 --workload active --memory-interval 5
```

Record identically configured outputs, modes, scaling, driver/kernel, load
and verified presentation cadence before and after each change. For idle,
leave the same scene visible with no ongoing client animation; for active,
drive the same repeatable window workload for the full sample on both
builds. Repeat samples. CPU is percentage of one core (a multithreaded
process can exceed 100%). By default RSS and PSS are endpoints, not peaks.
The optional memory window records timestamped [procfs RSS/PSS readings](https://docs.kernel.org/filesystems/proc.html)
and reports their median and maximum sampled value. The latter is not a
true interval peak. If collection falls behind, missed slots are counted
rather than filled with burst reads. Use the same frequency for both builds
and examine missed slots and unavailable observations before comparing them.
DRM engine time is per measurable DRM client and engine; a repeated FD is counted
once. Missing permissions, unsupported counters, or changing engine
inventory do not mean zero GPU use. These are not whole-machine power
measurements. Compare frame timing separately: reducing resource use
by dropping frames or lowering output refresh is not a pass.

Report disposable VM measurements separately from Debian/Mint on physical
DRM hardware. The collector does not imply the native session is ready.

## Repeatable paired comparisons

Collect at least three before/after pairs for **each** workload. Alternate
which build runs first, hold the same scene/display configuration and
refresh rate, and capture actual completed presentations in the **same
monotonic window** as the resource report. Use the collector's
`--clock-window` flag to include absolute `CLOCK_MONOTONIC` nanosecond bounds.
For timestamps recorded in the same clock domain, subtract that start before
converting to milliseconds and exclude receipts outside the bounds. Do not mix
guest and host monotonic clocks or convert from wall clock time. In a multihead test, use one
verified completion per intended scene update (e.g. after the last expected
CRTC receipt); do not count each CRTC as a separate scene or treat submitted
frames or client callbacks as scanout. Start idle measurement only after
the fixed test scene settles; it must not present new frames. For active
runs predeclare how many updates the finite test workload must present.

Pass a JSON manifest to the read-only comparator:

```sh
python3 scripts/compare-native-resources.py paired-runs.json > paired-result.json
```

Manifest fields:

- `version`: `1`. `builds`: `before` and `after` full Git commit IDs.
- `environment`: `kind` (`qemu` or `physical`), plus descriptive
  `backend`, `kernel`, `driver`, `outputs`, `idle_scene`, and
  `active_workload`. Record the same configuration for all captures.
- `seconds`: target capture duration, `memory_interval_seconds`:
  the common collector interval, and `active_expected_frames`: the
  planned count of actual active presentations in the window.
- `pairs.idle` and `pairs.active`: arrays of paired captures, three or
  more each. Every pair has a unique `id`, `order` (`before-first` or
  `after-first`), and `before` and `after` captures. A capture has
  `source_sha`, `resources` (the unchanged collector JSON object), and
  `present_ms` (sorted verified presentation timestamps, measured from
  capture start in milliseconds; an observed quiet window is `[]`).

Exit code 2 withholds resource comparisons for a workload if frame count,
rate, or pacing regresses. The report retains individual pacing outcomes
and paired deltas rather than inferring statistical significance. Missing
or partial memory/DRM readings remain `null` for their comparison even
when CPU information is available. The tool does not verify how the
caller acquired receipts, a hardware label, or whole-system power.

### Disposable mixed-density calibration

For the isolated guest's verified receipt bundles, use the stricter path:

```sh
python3 scripts/compare-native-resources.py --verified-qemu-traces paired-manifest.json > paired-result.json
```

Each capture in that manifest references a `resource_report` and
`receipt_log` relative to the manifest. The verifier derives timing from
the guest's original scanout receipts, checks the worker and clock domain,
and rejects missing, reused or overlapping capture windows. Verify the
bundle and build provenance separately; timestamps alone cannot establish
which binary was built or whether the hardware is physical.

The scoped QEMU capture uses two live XDG roles on 100% and 150% heads, a
30-second observed window per arm, and either no new frames (idle) or 24
submissions on a fixed 1.25-second grid (active). It requires an actual scene
receipt for sentinel 3 before sampling begins. The post-window sentinel is
not submitted until the collector publishes its actual monotonic stop time.
An independent trace check requires the exact 24 scene sequence numbers
(4–27) in the active sample and zero in the idle one. A coincidental number
of receipts is not enough. This slow cadence is for a repeatable VM resource
comparison, not a rendering throughput target.
