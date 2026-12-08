# Read-only GPU preflight kit for a dedicated Linux test machine

This archive is for the initial **non-presenting** test, not a Melania
installation. It does not register a desktop session, switch the virtual
terminal, set a video mode, or submit a frame to a monitor. Keep Labwc or
your existing desktop as the default. The binary includes other developer
flags; use only the enclosed preflight script for these checks.

The binary is built on Debian 12 (amd64). CI also checks its runtime and
the console rejection boundary on Ubuntu 24.04, the base of Mint 22.
Neither CI job is a physical hardware test. Review the attempt with the
machine owner before switching to a dedicated local text console. Never
run this kit through SSH, inside a graphical terminal, or with sudo.

Verify the downloaded archive against `ARCHIVE-SHA256SUMS`. Extract it into
a new directory you own, enter that directory and run `sha256sum -c SHA256SUMS`.
The `COMMIT` file identifies the source checked out by CI. Before starting
the hardware probe, `ldd target/debug/melania-native` should report no missing
libraries. The enclosed capability output always says the native session
is not ready.

From the active local text console, after explicit approval and only as the
locally logged-in user, run:

```sh
MELANIA_NATIVE_PHYSICAL_ACK=READ_ONLY_HARDWARE_PREFLIGHT \
  bash scripts/melania-native-physical-preflight.sh
```

Remain on that console until the result. The script refuses uncertain
platforms or a changed console and writes any results in a new private
directory. Share only the report details relevant to the test, not the
entire machine inventory. Even a limited pass does not verify physical
on-screen rendering, native login, suspension, recovery, or hotplug.
