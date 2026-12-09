# Ordinary native lock: disposable QEMU checks

These are deliberately opt-in probes, not a display-manager session or a
shipping screen lock. The normal Wayland input gate never reopens. Labwc
remains the default and the native login prerequisite stays false. This
ordinary path is distinct from protected S3 wake.

## Run the probes

Use a disposable Linux CI runner or development machine, **not an active
desktop session**. On Ubuntu 24.04, install the native compositor build
dependencies from the workflow plus QEMU, cloud-image-utils, genisoimage,
OVMF, Cairo and Wayland development headers/protocols. The runner creates and
deletes a temporary image overlay, a private virtual serial connection and
a QMP socket. The PAM account, helper, policy and ACLs are guest-only.
Use a fresh report directory for each plan:

```bash
cargo build -p melania-native --bin melania-native --bin qemu-lock-wire-client
for plan in refusal auth restore restore-input; do
    report="$(mktemp -d)"
    git rev-parse HEAD > "$report/checkout-sha.txt"
    git rev-parse 'HEAD^{tree}' > "$report/checkout-tree.txt"
    MELANIA_QEMU_NATIVE_VM=YES_DISPOSABLE_QEMU MELANIA_LOCK_ROLE_VM_PLAN="$plan" \
      bash scripts/run-qemu-native-lock-role-optics.sh \
      target/debug/melania-native target/debug/qemu-lock-wire-client "$report"
    printf '%s: %s\n' "$plan" "$report"
done
```

The CI workflow builds once, then gives each plan binaries from the exact
checkout, verifies their SHA-256 hashes and records its source SHA/tree,
Rust/QEMU versions, verified Ubuntu image hash, host/serial logs and raw PPMs
as separate artifacts. The Ubuntu vendor image is a moving input; use the
recorded hash when comparing an exact historical guest image. The evidence
checks dimensions, route/front identity and full pixels within each run,
not bit identity across different compiler/emulator/image versions.

The four plans cover a regression and three deliberately different results:

- **Refusal:** the trusted XDG output and real GPU-black optical barrier may
  complete, but default wire mode still refuses `LOCKED` and restores the
  disposable test console. No input is released.
- **Black + PAM:** real lock event while a kernel-verified black front is
  held; black and blocked input survive the trusted locker exiting. The
  ephemeral non-root PAM account rejects a wrong password and a revoked
  valid receipt. A fresh valid receipt stages a candidate but never paints
  or releases input in this plan.
- **Notes restore:** after the same checks, the original standalone Wayland
  Notes client is still alive. Its owned SHM is redrawn into a new GBM front,
  not the pre-lock framebuffer. The real KMS event, connector/encoder/CRTC
  and readback must match. Independent full QMP images before and after
  compare pixel for pixel. The input gate remains closed.
- **Notes-only input:** only after the independently confirmed Note restore,
  verified real tablet clicks and F9 downs/ups outside the window are
  rejected. One center click/focus and F9 press/release route only to the
  same Wayland surface. The app itself reports its exact events. The narrow
  focus is revoked and an independent final raster proves the same newly
  restored scanout stayed visible. This is not general input admission.

Historical pre-integration references (separate commits and runs):
[refusal/held](https://github.com/MVisobello/Melania-Desktop/actions/runs/48190671854),
[black + PAM](https://github.com/MVisobello/Melania-Desktop/actions/runs/48194897881),
[visual restore](https://github.com/MVisobello/Melania-Desktop/actions/runs/48202105013),
[scoped input](https://github.com/MVisobello/Melania-Desktop/actions/runs/48209284282).
The integration branch is based on `67c2e0814e3ce5efa175520ba8b1ecd50870884a`;
these historical artifacts do not substitute for its matrix.

## Before a real multi-monitor session

- The diagnostic GBM presenter currently refuses anything other than a
  singleton CRTC and one 1280×800 output. The bridge configures one lock
  surface, and the QMP checker samples one named virtual head. The Notes
  origin and hit bounds are also fixed. A two-entry pure evidence model is
  not a live multi-output implementation.
- Pin the complete *active* output inventory, exact DRM/seat scope,
  connector/encoder/CRTC, full mode and geometry for **each** head. Present
  freshly black owned buffers and verify routed events/readback plus an
  independently observed black capture on every head before `LOCKED` or
  PAM staging. Missing/changed route, hotplug, VT loss or scanout error
  invalidates the whole attempt; never infer coverage from one head.
- After successful, in-scope PAM, prepare fresh desktop fronts for every
  head, verify all real presentation receipts and optical captures under
  the same topology, then map the original live application's hit region
  using the actual output transforms, offsets, scale and bounds. Keep input
  closed on partial restore; topology, seat or application changes revoke
  any test input scope. A retest should include mixed scale, rotations,
  connector loss during black/restore, and the last unconfirmed frame.
- A production session still needs a trusted recovery/authentication UI,
  retries with rate limits and cancelled/expired receipts, policies for
  suspend/VT changes and fallback, and install/login validation. These
  probes grant none of that and validate no physical GPU/monitor.
