# Installed native diagnostic: disposable QEMU runtime check

This lane checks the *installed* optional diagnostic package, not the native
login session. It does not change Labwc, native readiness, any workstation or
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
investigate a failed attempt. This does not substitute for the existing apt
upgrade/downgrade lane, a full login or secure lock, nor for a real graphics
device. The GitHub Actions check runs on dedicated probe branches and on pull
requests that change the package builder or this check. Do not make
unsupported Mint or hardware claims.
