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
