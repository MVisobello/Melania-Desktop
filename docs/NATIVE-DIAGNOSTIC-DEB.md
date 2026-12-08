# Native compositor diagnostic .deb (QEMU only)

`melania-native-diagnostic` is a separate, optional package for the existing
Rust QEMU diagnostics. It does not replace the current
`melania-desktop-preview` package, its Labwc session, or another desktop. It
adds no global login entry, system service, PAM configuration, privilege
grant, maintainer script, or package relationship overriding Labwc. The
launcher exposes the existing capabilities and experimental Wayland-seat
commands without injecting flags or environment variables. The Rust binary
retains its real VT, disposable QEMU and explicit opt-in checks.
`NATIVE_SESSION_READY=false` remains expected.

## Build in a disposable target-distribution VM

Use the distro-compatible toolchain and native build dependencies for each
target image; do not assume binaries built against a newer glibc will run on
Debian or Mint. The package builder accepts amd64 Linux ELF input and records
the nominated source revision, but does not independently bind the ELF to
that commit. Build from the exact clean checked-out revision:

    test -f Cargo.lock || cargo generate-lockfile
    sha256sum Cargo.lock
    cargo build --locked --release -p melania-native --bin melania-native
    python3 scripts/package-native-diagnostic-deb.py \
      --binary target/release/melania-native --commit "$(git rev-parse HEAD)" \
      --version 0.1~vm1 --output reports/native-diagnostic-deb

For the isolated fixture, run
`python3 -m unittest discover -s tests -p test_native_diagnostic_deb.py`.
It builds and extracts genuine Debian archives using two interchangeable ELF
fixtures and verifies package contents, coexistence with a Labwc registration
and default, old/new/old payload versions, and rejection of unsupported
launcher arguments. It does **not** configure any package or run Rust.

## CI dependency resolution

The lifecycle builds the exact candidate and its PR merge first parent, or
an explicitly pinned previous main revision for standalone probes. CI resolves
the baseline lock and reuses it if the tracked manifests and resolver
configuration have not changed. Otherwise CI resolves the candidate separately.
Both builds use `--locked`. The lane publishes source revisions, fingerprints of
both lockfiles and Cargo/Rust versions. This fixes resolution within each lane,
not between independent runs against the registry.

## Remaining VM and release acceptance

1. On fresh amd64 Debian and Mint guests, build old and new exact revisions
   using distinct increasing package versions. Verify package dependencies and
   the source revision, then use apt to install, upgrade, explicitly downgrade
   and remove the diagnostic package. Check version and COMMIT after each
   transition, and verify a separately installed Labwc session and existing
   display-manager configuration are untouched.
2. Run `melania-native-diagnostic --capabilities` as an ordinary account
   after install/upgrade/downgrade. Require the readiness flag to remain false
   and the experimental entry to refuse an ordinary PTY/desktop. Exercise the
   actual installed binary's opt-in DRM path from the existing disposable QEMU
   dedicated-VT fixture and verify clean KMS restore and release.
3. Separately prove the normal-session lock, authenticated unlock and safe
   recovery to the graphical login/available Labwc session. A VM diagnostics
   package is not native login packaging. Do not register a native login
   desktop entry or change the default based on this fixture alone.
