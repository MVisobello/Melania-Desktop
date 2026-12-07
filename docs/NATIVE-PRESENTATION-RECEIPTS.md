# Verified native presentation receipt timestamps

The isolated ordinary two-head QEMU SHM worker can record
`MELANIA_NATIVE_QEMU_SCENE_RECEIPT` once per scene, after all required
kernel presentation receipts have been checked. The trace is explicitly
enabled with `MELANIA_NATIVE_QEMU_PRESENTATION_CLOCK=YES_DISPOSABLE_QEMU`
inside the existing isolated guest and dedicated VT. It is not enabled for
ordinary users, a mode preview, or XWayland. Its timestamp is when the worker
observes the settled scene in guest `CLOCK_MONOTONIC`, not the panel scan
edge, an application callback, a modeset, or a new-lease recovery receipt.

For a matched performance comparison, collect a resource report using
`measure-native-resources.py --clock-window` in the same guest. Start after
the worker is warmed up and has acknowledged at least one scene. Let it
acknowledge a final scene outside the measurement after collecting the
report, so an idle trace is not confused with an exited worker or missing log.

```sh
python3 scripts/extract-native-receipt-window.py guest-worker.log run-resources.json
```

The extractor outputs millisecond offsets for the paired comparison tool.
The report and trace must match the same boot, compositor PID and process
start time, and Linux time namespace. Similar monotonic times from two
different guest boots or processes are not interchangeable. The collector
rejects sampling from a different time namespace, even on the same host.
If the kernel does not expose a time namespace identity, a report can
still carry local process counters but cannot be joined to worker receipts.
It rejects missing window coverage, changed epoch or sequence, incomplete
receipts, and a scene that is not backed by kernel scanout markers and the
matching worker acknowledgement. The dual-output mixed-DPI smoke case
checks the new trace against its real frames. None of these diagnostics
proves physical GPU persistence or measures whole-machine power.

For paired QEMU comparisons, prefer the strict file-based input:

```sh
python3 scripts/compare-native-resources.py manifest.json --verified-qemu-traces
```

For each `before` and `after` capture, keep the full `source_sha` and set
`resource_report` and `receipt_log` to paths below the manifest directory.
Do not include embedded `resources` or `present_ms` in this mode. Preserve
each pair in the same guest clock domain, run two separate processes in
the declared order, and do not overlap windows. The tool verifies these
constraints and derives presentation pacing from the native receipt
files. The source labels still require externally logged build provenance.

The separate **Melania native QEMU resource windows** workflow warms up
two real XDG windows at 100% and 150%, then exercises 12 seconds of idle
and 12 seconds with 24 alternating, 500 ms SHM updates. Each process
has an actual changing scene before and after the measured window.
The sampler starts on the same guest's monotonic clock; a missed time
slot is a failure, never a burst of catch-up frames. The guest restores
both scanout routes after each trial and exports the original resource
JSON, verified scene receipts, and checkout/binary checksums as an
artifact. This one-build smoke is not a measured improvement. The
paired comparison requires before/after builds in the same disposable
guest and at least three counterbalanced pairs for each workload.

For the separate same-boot paired trial, prepare two native binaries with
identical diagnostic protocol support and their exact source provenance.
Build the candidate and the fixture binaries in `target/debug`. Run on a
machine capable of starting the disposable QEMU guest:

```sh
MELANIA_QEMU_NATIVE_VM=YES_DISPOSABLE_QEMU \
MELANIA_QEMU_FOCUSED_MODE=resource-pairs \
MELANIA_QEMU_RESOURCE_BASELINE_BIN=/path/to/baseline/melania-native \
MELANIA_QEMU_RESOURCE_BASELINE_SHA='<full-source-commit>' \
MELANIA_QEMU_RESOURCE_BASELINE_SHA256='<verified-baseline-binary-sha256>' \
MELANIA_QEMU_NATIVE_REPORT_DIR=reports/native-resource-pairs \
bash scripts/run-qemu-direct-gpu-focused.sh
```

Four pairs per workload are run before/after, after/before, before/after,
after/before in the same guest. Each capture starts a new compositor
process and proves that console scanout was restored before the next
one. The host writes original reports, kernel-backed receipts, binary
checksums and the strict comparison manifest. An ordinary assertion
failure does not produce a comparison; a pacing failure can produce
a comparison marked withheld and returns nonzero. CPU/RSS/PSS are
process counters and GPU engine measurements remain unavailable where
the driver does not expose attributable counters. No claim is made
about physical GPUs or whole-machine power.

The separate paired idle polling workflow fixes the baseline commit to
the probe-compatible 12 ms reference build and the candidate to the
checked-out desktop build (250 ms idle fallback). Both use the same Rust
toolchain, dependency lock, FD readiness sources and scene instrumentation.
It measures the effect of this idle-poll change, not all compositor
optimizations.
