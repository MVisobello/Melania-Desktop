# Installed native diagnostic: disposable QEMU runtime check

The default lane checks the *installed* optional diagnostic package. The
explicit profiles below also use a real display-manager login inside QEMU,
not a registered production/native desktop session. It does not change Labwc, native readiness, any workstation or
its display manager. Use a fresh, compatible Ubuntu 24.04 (Mint 22 ABI
comparability only, not Mint certification) or Debian amd64 cloud image.
Build native and the Wayland fixture from the same exact clean revision
against the guest distro ABI, and obtain the image's checksum from its
official release manifest. Run on a separate Linux QEMU host with the guest's
image, package and fixture as inputs:

```bash
revision="$(git rev-parse HEAD)"
test -f Cargo.lock || cargo generate-lockfile
cargo build --locked -p melania-native --bin melania-native --bin qemu-continuous-client
python3 scripts/package-native-diagnostic-deb.py \
  --binary target/debug/melania-native --commit "$revision" \
  --version '0.1~vm2' --output reports/native-diagnostic-deb
MELANIA_QEMU_NATIVE_VM=YES_DISPOSABLE_QEMU \
  bash scripts/run-qemu-native-diagnostic-package.sh \
  reports/native-diagnostic-deb/melania-native-diagnostic_0.1~vm2_amd64.deb \
  target/debug/qemu-continuous-client "$cloud_qcow2" "$official_sha256" \
  "$revision" '0.1~vm2' reports/installed-native-runtime
```

The host never installs a package, never opens a graphics device, and leaves
the cloud image untouched. The only payload server authority is the `.deb`;
the read-only ISO has no standalone compositor executable. Inside QEMU, apt
installs it, the guest checks version, source marker and exact executable
digest, and an ordinary account confirms the launcher refuses non-VT input
even with diagnostic opt-ins. The compositor must run via the installed
launcher on `/dev/tty1`; the kernel executable path must be the installed
package's native binary. A real separate Wayland client submits two DMA-BUF frames followed by ten
SHM frames: the guest requires 12 unique kernel receipts
and 12 matching client callbacks, KMS/connector restore, device release in
order, socket and compositor exit, and package removal. The fixture compares
existing login files before and after the runtime and removal.

Archive SHA, image SHA and original normalized serial log are sufficient to
investigate a failed attempt. The default lane does not substitute for the separate upgrade/downgrade,
login or secure-lock checks, nor for a real graphics device. The GitHub Actions check runs on dedicated probe branches and on pull
requests that change the package builder or this check. Do not make
unsupported Mint or hardware claims.


## Authenticated and package-transition profiles

The optional Greetd profile authenticates a normal VM-only user on the
active local VT, using the distro's PAM and logind. It launches the native
executable from the installed package, verifies genuine client/KMS
receipts and releases that session before a separate authenticated login
to Labwc. Engaging this profile does not install a desktop entry, modify
the default display manager, or change any workstation file.

The persistent profile presents 48 client frames, pauses its commits for
15 seconds, resumes the same client and separately samples the still-live
native process. The transition profile uses two distinct package bytes
and source commits in the same disposable guest: install the first,
upgrade, run the authenticated persistent session, return to Labwc, then
downgrade and prove the exact old package and unchanged default. There
must be one complete ordered proof, not another runtime executable or
a replayed package/version marker.

The matching focused test is selected only on a device-independent GitHub
probe branch of the form
`probe/packaging/native-greetd-upgrade/<commit-prefix>`. Default workflow
runs retain their existing non-login diagnostic. These results remain VM
evidence; physical rendering, suspension, safe desktop locking and
release-native session support have separate gates.

## Failure handoff to a new Labwc login

These two single-package profiles are separate from a clean native logout:

| Probe branch prefix | Runner workload | Required native outcome |
| --- | --- | --- |
| `probe/packaging/native-greetd-refusal/` | `startup-refusal` | The installed executable rejects the intentionally missing Wayland opt-in with exit 78, before opening DRM or publishing a Wayland socket. |
| `probe/packaging/native-greetd-runtime/` | `runtime-incomplete` | A real client completes 12 frames with matching kernel and client receipts. The stock finite 24-frame test then times out, restores the CRTC, releases libseat/DRM on the error path and exits 1. An extra compositor-only repaint on client removal is not counted as a client frame. |

To use either workload locally, add
`MELANIA_QEMU_INSTALLED_NATIVE_LOGIN=YES_DISPOSABLE_QEMU` and
`MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD=<workload>` to the QEMU host
runner invocation above. Use a fresh report directory and no previous
package. No login is registered by the package or selected by default.

The immutable guest fixture uses real Greetd/PAM on seat0/VT1. Root must
observe the old logind session and scope retire before the greeter can
start a new PAM conversation. In the runtime profile, root also pins
the installed process, listening Wayland socket and DRM descriptor,
then observes the process reaped and the original socket, lock and
kernel listener gone. The fixture deletes no stale socket to make the
proof pass. The new Labwc session must have a different logind ID, keep
the same active VT and seat, and accept a real Wayland client.

Only these two failure profiles use the host two-phase watchdog:
1,500 seconds to observe the exact APT-verified archive receipt, then a
non-renewing host completion deadline no earlier than the original
1,200-second host deadline or 300 seconds after the receipt. The guest's
210-second login window and the existing frame deadlines are unchanged.
Other profiles retain the original host watchdog.

Signed QEMU evidence: [startup refusal](https://github.com/MVisobello/Melania-Desktop/actions/runs/48269404157)
(artifact 16266737433) and [bounded runtime failure](https://github.com/MVisobello/Melania-Desktop/actions/runs/48272216293)
(artifact 16269710396). The latter proves a diagnostic timeout and
cooperative error cleanup, not a process crash, GPU reset, general
hardware recovery or readiness to change the default desktop session.

## Graphical lock in an installed diagnostic session

The explicitly selected `probe/packaging/native-greetd-graphical-lock/`
profile uses the exact installed compositor under Greetd/logind and the
separate packaged PAM policy. This is not a general desktop login mode.
The test requires two virtual displays, the original Wayland clients,
and real virtual USB input. It does not replace the authentication
service or pass a password directly to the compositor.

[Exact QEMU run](https://github.com/MVisobello/Melania-Desktop/actions/runs/49099998807)
(artifact 16670798167) observed this sequence:

1. Root pinned the installed process in the active native logind scope.
2. The registered virtual USB keyboard triggered Super+L without a signal.
   The original focused client received the balanced Super press/release
   but not the intercepted L.
3. On the wrong password, the primary lock card showed the rejection
   and the second output remained black.
4. On the correct password, both outputs matched the original application
   pixels byte for byte and the same client received new keyboard input.
5. The original scope retired. A fresh authenticated Labwc session ran
   a client, and both packages were removed in the disposable guest.

This is the installed diagnostic profile with virtual input, not a
general desktop login mode or proof of a physical keyboard.
The result does not authorize an ordinary native package, a physical
run, or a change to the default session. In particular, the headless
`ext-session-lock-v1` experiment is not the path demonstrated by this
test. A normal session must bind a lock request to verified seat/output
ownership, allow protected input and local authentication only in that
live scope, and verify repaint before unblocking desktop input.
